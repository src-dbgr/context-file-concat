//! The scan and the generation for callers on a Tokio runtime (feature `tokio`).
//!
//! Nothing is scanned or generated here. Each function runs its blocking counterpart
//! on Tokio's blocking pool ([`run_blocking`]) and adds the two things an async
//! caller needs on top of it:
//!
//! - **A panic is an error.** Where the blocking function passes a panic on to its
//!   caller, the async one ends with [`CoreError::WorkerFailed`].
//! - **Dropping the future ends the work.** A future that is dropped (its task was
//!   aborted, a `select!` went another way) cannot stop a blocking thread, so it
//!   cancels the work instead: work that has not begun never does, work that runs
//!   ends at its next cancellation point, as if the caller had raised its flag
//!   (which is left alone). Nobody is there to wait for that, so the work ends
//!   shortly after the drop, not with it.
//!
//! The futures borrow nothing (`'static`), so they can be handed to `tokio::spawn`
//! as they are.

use crate::cancellation::Cancellation;
use crate::{
    CoreError, DirectoryScanner, FileHandler, FileItem, GenerationObserver, GenerationRequest,
    ScanListing, ScanProgress, ScanRequest,
};
use std::collections::HashSet;
use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tokio::task::AbortHandle;

/// A blocking task that panicked, or that the runtime did not run to its end.
impl From<tokio::task::JoinError> for CoreError {
    fn from(error: tokio::task::JoinError) -> Self {
        CoreError::WorkerFailed(error.to_string())
    }
}

/// Runs `work` on Tokio's blocking pool and returns its result.
///
/// `work` is handed what it has to ask whether it is to end early: that is the case
/// once `cancel_flag` is raised, and once the future returned here is dropped.
async fn run_blocking<T, W>(cancel_flag: Arc<AtomicBool>, work: W) -> Result<T, CoreError>
where
    T: Send + 'static,
    W: for<'a> FnOnce(Cancellation<'a>) -> T + Send + 'static,
{
    let abandoned = Arc::new(AtomicBool::new(false));
    let for_work = Arc::clone(&abandoned);
    let task = tokio::task::spawn_blocking(move || {
        work(Cancellation::requested_by(&cancel_flag).or_abandoned(&for_work))
    });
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
        cancel_flag: Arc<AtomicBool>,
        progress_callback: F,
    ) -> impl Future<Output = Result<ScanListing, CoreError>> + Send + 'static
    where
        F: Fn(ScanProgress) + Send + 'static,
    {
        let (scanner, request) = (self.clone(), request.clone());
        async move {
            run_blocking(cancel_flag, move |cancellation| {
                scanner.scan_until(&request, cancellation, progress_callback)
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
        cancel_flag: Arc<AtomicBool>,
        progress_callback: F,
        on_batch: B,
    ) -> impl Future<Output = Result<HashSet<String>, CoreError>> + Send + 'static
    where
        F: Fn(ScanProgress) + Send + 'static,
        B: Fn(Vec<FileItem>) + Send + Sync + 'static,
    {
        let (scanner, request) = (self.clone(), request.clone());
        async move {
            run_blocking(cancel_flag, move |cancellation| {
                scanner.scan_in_batches_until(&request, cancellation, progress_callback, on_batch)
            })
            .await?
        }
    }
}

impl FileHandler {
    /// [`FileHandler::generate`] for a Tokio runtime: the document is built on the
    /// blocking pool, where `observer` is called as well. To look at an observer
    /// afterwards, pass an `Arc` of it.
    ///
    /// A panic of the generation or of the observer ends it with
    /// [`CoreError::WorkerFailed`]. A generation whose future is dropped ends between
    /// two files, like one that is cancelled through `cancel_flag`: once the reads
    /// that were running have ended, it reads no file any more.
    ///
    /// The future borrows nothing (the request and the observer are its own): it can
    /// be spawned.
    ///
    /// Available with the feature `tokio`.
    pub async fn generate_async<O>(
        request: GenerationRequest,
        cancel_flag: Arc<AtomicBool>,
        observer: O,
    ) -> Result<String, CoreError>
    where
        O: GenerationObserver + Send + 'static,
    {
        run_blocking(cancel_flag, move |cancellation| {
            FileHandler::generate_until(request, cancellation, &observer)
        })
        .await?
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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

    fn never() -> Arc<AtomicBool> {
        Arc::new(AtomicBool::new(false))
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
        GenerationRequest {
            selected_files: selected_files.to_vec(),
            root_path: root.to_path_buf(),
            include_tree: false,
            items_for_tree: Vec::new(),
            tree_ignore_patterns: HashSet::new(),
            use_relative_paths: true,
            max_file_size: crate::DEFAULT_MAX_FILE_SIZE,
            max_output_size: u64::MAX,
            expected_output_size: 0,
        }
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
        let cancel_flag = never();
        cancel_flag.store(true, Ordering::SeqCst);
        let cancelled = run_blocking(cancel_flag, |cancellation| cancellation.is_cancelled());
        assert!(matches!(cancelled.await, Ok(true)));
    }

    #[tokio::test]
    async fn work_that_panics_is_an_error() {
        let result: Result<(), _> =
            run_blocking(never(), |_| panic!("deliberate panic of the work")).await;
        let error = result.unwrap_err();
        assert!(
            matches!(&error, CoreError::WorkerFailed(reason) if reason.contains("deliberate panic of the work")),
            "{error:?}"
        );
    }

    /// The work stands still in the middle when its future is dropped: from then on
    /// it is cancelled, although nobody raised the flag of the caller.
    #[tokio::test]
    async fn dropping_the_future_cancels_the_work_that_is_running() {
        let cancel_flag = never();
        let (seen, mut sightings) = unbounded_channel();
        let (go_on, gate) = mpsc::channel::<()>();
        let task = tokio::spawn(run_blocking(cancel_flag.clone(), move |cancellation| {
            seen.send(cancellation.is_cancelled()).unwrap();
            gate.recv().unwrap();
            seen.send(cancellation.is_cancelled()).unwrap();
        }));
        assert_eq!(sightings.recv().await, Some(false), "the work is running");

        task.abort();
        assert!(task.await.unwrap_err().is_cancelled(), "the future is gone");
        go_on.send(()).unwrap();

        assert_eq!(sightings.recv().await, Some(true));
        assert!(!cancel_flag.load(Ordering::SeqCst));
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

            let ran = never();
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
            .scan(&request, &AtomicBool::new(false), |_| {})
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
            .unwrap();
        assert_eq!(
            paths_of(&batches.lock().unwrap()),
            paths_of(&blocking_items)
        );
        assert_eq!(patterns, blocking_patterns);
    }

    #[tokio::test]
    async fn a_scan_that_is_cancelled_through_its_flag_returns_what_it_has() {
        let (_dir, root, paths) = project(30);
        let cancel_flag = never();
        cancel_flag.store(true, Ordering::SeqCst);

        let items = DirectoryScanner::new(HashSet::new())
            .scan_async(&ScanRequest::project(&root, None), cancel_flag, |_| {})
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
            matches!(&error, CoreError::WorkerFailed(reason) if reason.contains("Deliberate panic in callback")),
            "{error:?}"
        );
    }

    /// The walk stands still in its first progress report when the task that awaits
    /// the scan is aborted. Let go, it ends at once: no further entry is reported.
    #[tokio::test]
    async fn a_scan_whose_future_is_dropped_ends_at_its_next_entry() {
        let (_dir, root, _) = project(200);
        let scanner = DirectoryScanner::new_with_throttle(HashSet::new(), Duration::ZERO);
        let cancel_flag = never();
        let reports = Arc::new(AtomicUsize::new(0));
        let (first_report, mut walk_is_held) = unbounded_channel();
        let (go_on, gate) = mpsc::channel::<()>();
        let (ended, mut end) = unbounded_channel();

        let task = tokio::spawn({
            let (cancel_flag, reports) = (cancel_flag.clone(), reports.clone());
            let ended = ReportsEnd(ended);
            let on_progress = move |_| {
                let _owned_by_the_scan = &ended;
                if reports.fetch_add(1, Ordering::SeqCst) == 0 {
                    first_report.send(()).unwrap();
                    gate.recv().unwrap();
                }
            };
            scanner.scan_async(&ScanRequest::project(&root, None), cancel_flag, on_progress)
        });
        walk_is_held.recv().await.unwrap();

        task.abort();
        assert!(task.await.unwrap_err().is_cancelled(), "the future is gone");
        go_on.send(()).unwrap();
        end.recv().await.unwrap();

        assert_eq!(reports.load(Ordering::SeqCst), 1, "of 200 entries");
        assert!(!cancel_flag.load(Ordering::SeqCst));
    }

    // --- generation ---

    /// Counts the files that were appended and can stand still in the first of them.
    struct Appended {
        count: Arc<AtomicUsize>,
        /// Told when the first file was appended; the generation then waits for the
        /// gate.
        hold_first: Option<(UnboundedSender<()>, mpsc::Receiver<()>)>,
        panic: bool,
        cancel_after_first: Option<Arc<AtomicBool>>,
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

    impl GenerationObserver for Appended {
        fn file_appended(&self, _file_path: &Path) {
            assert!(!self.panic, "deliberate panic of the observer");
            if self.count.fetch_add(1, Ordering::SeqCst) > 0 {
                return;
            }
            if let Some(flag) = &self.cancel_after_first {
                flag.store(true, Ordering::SeqCst);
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
            FileHandler::generate(request(&paths, &root), &AtomicBool::new(false), &()).unwrap();
        let document = FileHandler::generate_async(
            request(&paths, &root),
            never(),
            Appended::counting(&count),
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
        let cancel_flag = never();
        let observer = Appended {
            cancel_after_first: Some(cancel_flag.clone()),
            ..Appended::counting(&count)
        };

        let result = FileHandler::generate_async(request(&paths, &root), cancel_flag, observer);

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
        let result = FileHandler::generate_async(too_small, never(), ()).await;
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

        let result = FileHandler::generate_async(request(&paths, &root), never(), observer).await;

        let error = result.unwrap_err();
        assert!(
            matches!(&error, CoreError::WorkerFailed(reason) if reason.contains("deliberate panic of the observer")),
            "{error:?}"
        );
    }

    /// The generation stands still after its first file when the task that awaits it
    /// is aborted. Let go, it ends before the second file, as if it had been
    /// cancelled, and takes its reading threads with it.
    #[tokio::test]
    async fn a_generation_whose_future_is_dropped_ends_before_its_next_file() {
        let (_dir, root, paths) = project(200);
        let cancel_flag = never();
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
            cancel_flag.clone(),
            observer,
        ));
        generation_is_held.recv().await.unwrap();

        task.abort();
        assert!(task.await.unwrap_err().is_cancelled(), "the future is gone");
        go_on.send(()).unwrap();
        // The observer is dropped when the generation has returned on its thread.
        end.recv().await.unwrap();

        assert_eq!(count.load(Ordering::SeqCst), 1, "of 200 files");
        assert!(!cancel_flag.load(Ordering::SeqCst));
    }
}
