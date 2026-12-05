//! Loads the entries of a list on several threads and hands them out in the order of
//! the list, loading only a bounded amount ahead of what has been taken.
//!
//! This is the concurrency behind the output generation, kept apart from what is
//! loaded: a [`Source`] says how an entry is loaded, [`ReadAhead`] decides when, and
//! [`Limits`] how far ahead. The guarantees:
//!
//! - **Order.** [`ReadAhead::next`] yields entry 0, 1, 2, … whatever order the loads
//!   finish in.
//! - **Bounded lead.** At most [`Limits::max_entries_ahead`] entries are started
//!   beyond those already taken, and the loads beyond them weigh at most
//!   [`Limits::max_bytes_ahead`] together. The one exception keeps the pipeline
//!   moving: the entry that is due next is loaded whatever it weighs, so the memory
//!   held is at most the byte limit plus one entry.
//! - **Stop.** Dropping the [`ReadAhead`] starts no further load;
//!   [`ReadAhead::stop`] also waits until the loads that were running have ended.
//! - **Off the runtime.** The source is only called on Tokio's blocking pool.

use super::CoreError;
use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use tokio::sync::Notify;
use tokio::task::JoinHandle;

/// How an entry of the list is obtained. Both steps may block.
pub(super) trait Source: Send + Sync + 'static {
    type Entry: Send + 'static;

    /// The number of entries.
    fn len(&self) -> usize;

    /// Looks at entry `index` without loading it: either it is settled by that
    /// alone, or it tells what loading it will weigh.
    fn probe(&self, index: usize) -> Probed<Self::Entry>;

    /// Loads entry `index`. Only called after [`Self::probe`] announced a weight.
    fn load(&self, index: usize) -> Self::Entry;
}

/// What [`Source::probe`] found.
pub(super) enum Probed<T> {
    /// The entry, known without loading anything of weight.
    Settled(T),
    /// The entry has to be loaded, which holds about this many bytes of memory.
    Weighs(u64),
}

/// How much is loaded at a time and ahead of what has been taken.
#[derive(Debug, Clone, Copy)]
pub(super) struct Limits {
    /// The number of threads that load.
    pub workers: usize,
    /// The most entries that are started beyond those taken.
    pub max_entries_ahead: usize,
    /// The most the loads beyond those taken weigh together, in bytes.
    pub max_bytes_ahead: u64,
}

/// The entries of a [`Source`], in order. See the module documentation.
pub(super) struct ReadAhead<S: Source> {
    shared: Arc<Shared<S>>,
    workers: Vec<JoinHandle<()>>,
}

struct Shared<S: Source> {
    source: S,
    limits: Limits,
    state: Mutex<State<S::Entry>>,
    /// Signalled when a worker may be able to go on: an entry was taken, or the
    /// pipeline stopped.
    progress: Condvar,
    /// Signalled when the entry that is due next has arrived, or never will.
    head_arrived: Notify,
}

struct State<T> {
    /// The index of the entry that is taken next.
    taken: usize,
    /// The index of the entry that is started next. `started - taken` entries are
    /// under way; `window` holds one slot for each, the first for entry `taken`.
    started: usize,
    window: VecDeque<Slot<T>>,
    /// What the loads under way weigh together.
    bytes_ahead: u64,
    /// No further load is to be started.
    stopped: bool,
    /// A worker panicked: an entry is missing for good.
    failed: bool,
}

struct Slot<T> {
    entry: Option<T>,
    bytes: u64,
}

impl<S: Source> ReadAhead<S> {
    /// Starts loading the entries of `source`. Must be called within a Tokio runtime.
    pub fn start(source: S, limits: Limits) -> Self {
        let workers = limits.workers.max(1).min(source.len());
        let shared = Arc::new(Shared {
            source,
            limits,
            state: Mutex::new(State {
                taken: 0,
                started: 0,
                window: VecDeque::new(),
                bytes_ahead: 0,
                stopped: false,
                failed: false,
            }),
            progress: Condvar::new(),
            head_arrived: Notify::new(),
        });
        let workers = (0..workers)
            .map(|_| {
                let shared = Arc::clone(&shared);
                tokio::task::spawn_blocking(move || shared.work())
            })
            .collect();
        Self { shared, workers }
    }

    /// The next entry in the order of the source; `None` after the last one.
    pub async fn next(&mut self) -> Result<Option<S::Entry>, CoreError> {
        loop {
            if let Some(next) = self.shared.take()? {
                return Ok(next);
            }
            self.shared.head_arrived.notified().await;
        }
    }

    /// Ends the loading: no further entry is started, and this returns once the
    /// loads that were running have ended.
    pub async fn stop(mut self) {
        self.shared.stop();
        for worker in std::mem::take(&mut self.workers) {
            // A worker that panicked has reported that through `next`.
            let _ = worker.await;
        }
    }
}

impl<S: Source> Drop for ReadAhead<S> {
    fn drop(&mut self) {
        self.shared.stop();
    }
}

impl<S: Source> Shared<S> {
    /// The state. A panic cannot leave it half-changed (nothing that can panic runs
    /// while it is locked), so a poisoned lock is as good as any.
    fn state(&self) -> MutexGuard<'_, State<S::Entry>> {
        self.state
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }

    fn stop(&self) {
        self.state().stopped = true;
        self.progress.notify_all();
    }

    /// Takes the entry that is due, if it has arrived: `Some(None)` after the last
    /// one, `None` while it is still being loaded.
    #[allow(clippy::type_complexity)]
    fn take(&self) -> Result<Option<Option<S::Entry>>, CoreError> {
        let mut state = self.state();
        if state.taken == self.source.len() {
            return Ok(Some(None));
        }
        let arrived = state
            .window
            .front_mut()
            .and_then(|slot| slot.entry.take().map(|entry| (entry, slot.bytes)));
        let Some((entry, bytes)) = arrived else {
            return if state.failed {
                Err(CoreError::Join(
                    "a thread reading the selected files panicked".to_string(),
                ))
            } else {
                Ok(None)
            };
        };
        state.window.pop_front();
        state.taken += 1;
        state.bytes_ahead -= bytes;
        drop(state);
        self.progress.notify_all();
        Ok(Some(Some(entry)))
    }

    /// The body of a worker: starts entries until none is left or the pipeline stops.
    fn work(&self) {
        let _report = ReportPanic(self);
        while let Some(index) = self.start_next() {
            let entry = match self.source.probe(index) {
                Probed::Settled(entry) => entry,
                Probed::Weighs(bytes) => {
                    if !self.admit(index, bytes) {
                        return;
                    }
                    self.source.load(index)
                }
            };
            self.deliver(index, entry);
        }
    }

    /// Claims the next entry, waiting while the lead is used up. `None`: nothing
    /// is left to start.
    fn start_next(&self) -> Option<usize> {
        let mut state = self.state();
        loop {
            if state.stopped || state.started == self.source.len() {
                return None;
            }
            if state.started - state.taken < self.limits.max_entries_ahead.max(1) {
                break;
            }
            state = self.wait(state);
        }
        let index = state.started;
        state.started += 1;
        state.window.push_back(Slot {
            entry: None,
            bytes: 0,
        });
        Some(index)
    }

    /// Waits until loading `bytes` for entry `index` keeps within the byte limit, or
    /// until the entry is the one that is due. `false`: the pipeline stopped.
    fn admit(&self, index: usize, bytes: u64) -> bool {
        let mut state = self.state();
        loop {
            if state.stopped {
                return false;
            }
            let fits = state.bytes_ahead.saturating_add(bytes) <= self.limits.max_bytes_ahead;
            if fits || index == state.taken {
                break;
            }
            state = self.wait(state);
        }
        state.bytes_ahead = state.bytes_ahead.saturating_add(bytes);
        let taken = state.taken;
        state.window[index - taken].bytes = bytes;
        true
    }

    /// Puts a loaded entry where [`Self::take`] finds it.
    fn deliver(&self, index: usize, entry: S::Entry) {
        let mut state = self.state();
        if state.stopped {
            return;
        }
        let taken = state.taken;
        state.window[index - taken].entry = Some(entry);
        if index == taken {
            drop(state);
            self.head_arrived.notify_one();
        }
    }

    fn wait<'a>(&self, state: MutexGuard<'a, State<S::Entry>>) -> MutexGuard<'a, State<S::Entry>> {
        self.progress
            .wait(state)
            .unwrap_or_else(|poison| poison.into_inner())
    }
}

/// Tells the pipeline that its worker panicked, so that [`ReadAhead::next`] ends with
/// an error instead of waiting for an entry that will not come.
struct ReportPanic<'a, S: Source>(&'a Shared<S>);

impl<S: Source> Drop for ReportPanic<'_, S> {
    fn drop(&mut self) {
        if std::thread::panicking() {
            let mut state = self.0.state();
            state.failed = true;
            state.stopped = true;
            drop(state);
            self.0.progress.notify_all();
            self.0.head_arrived.notify_one();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc;

    const ROOMY: Limits = Limits {
        workers: 4,
        max_entries_ahead: 64,
        max_bytes_ahead: u64::MAX,
    };

    /// A source of `len` entries, each its own index, each weighing `weight`. It
    /// reports every probe and every load, and can hold one load back until another
    /// one has happened.
    struct Numbers {
        len: usize,
        weight: u64,
        probes: AtomicUsize,
        loads: AtomicUsize,
        probed: Mutex<mpsc::Sender<usize>>,
        loaded: Mutex<mpsc::Sender<usize>>,
        /// `(held, until)`: the load of `held` does not return before `until` was
        /// loaded.
        hold: Option<(usize, usize)>,
        release: (Mutex<bool>, Condvar),
        panic_at: Option<usize>,
    }

    struct Reports {
        probed: mpsc::Receiver<usize>,
        loaded: mpsc::Receiver<usize>,
    }

    fn numbers(len: usize, weight: u64) -> (Numbers, Reports) {
        let (probed, probed_reports) = mpsc::channel();
        let (loaded, loaded_reports) = mpsc::channel();
        (
            Numbers {
                len,
                weight,
                probes: AtomicUsize::new(0),
                loads: AtomicUsize::new(0),
                probed: Mutex::new(probed),
                loaded: Mutex::new(loaded),
                hold: None,
                release: (Mutex::new(false), Condvar::new()),
                panic_at: None,
            },
            Reports {
                probed: probed_reports,
                loaded: loaded_reports,
            },
        )
    }

    impl Source for Arc<Numbers> {
        type Entry = usize;

        fn len(&self) -> usize {
            self.len
        }

        fn probe(&self, index: usize) -> Probed<usize> {
            self.probes.fetch_add(1, Ordering::SeqCst);
            let _ = self.probed.lock().unwrap().send(index);
            if self.weight == 0 {
                Probed::Settled(index)
            } else {
                Probed::Weighs(self.weight)
            }
        }

        fn load(&self, index: usize) -> usize {
            assert_ne!(Some(index), self.panic_at, "the load that is to panic");
            self.loads.fetch_add(1, Ordering::SeqCst);
            let (released, changed) = &self.release;
            match self.hold {
                Some((held, _)) if held == index => {
                    let mut released = released.lock().unwrap();
                    while !*released {
                        released = changed.wait(released).unwrap();
                    }
                }
                Some((_, until)) if until == index => {
                    *released.lock().unwrap() = true;
                    changed.notify_all();
                }
                _ => {}
            }
            let _ = self.loaded.lock().unwrap().send(index);
            index
        }
    }

    async fn drain<S: Source>(entries: &mut ReadAhead<S>) -> Vec<S::Entry> {
        let mut all = Vec::new();
        while let Some(entry) = entries.next().await.unwrap() {
            all.push(entry);
        }
        all
    }

    #[tokio::test]
    async fn entries_come_in_order_and_each_once() {
        for weight in [0, 1] {
            let (source, _reports) = numbers(500, weight);
            let source = Arc::new(source);
            let mut entries = ReadAhead::start(Arc::clone(&source), ROOMY);

            assert_eq!(drain(&mut entries).await, (0..500).collect::<Vec<_>>());
            assert_eq!(entries.next().await.unwrap(), None, "the end stays the end");
            entries.stop().await;
            assert_eq!(source.probes.load(Ordering::SeqCst), 500);
            assert_eq!(source.loads.load(Ordering::SeqCst), 500 * weight as usize);
        }
    }

    #[tokio::test]
    async fn an_empty_source_ends_at_once() {
        let (source, _reports) = numbers(0, 1);
        let mut entries = ReadAhead::start(Arc::new(source), ROOMY);
        assert_eq!(entries.next().await.unwrap(), None);
        entries.stop().await;
    }

    /// The first entry is still being loaded when later ones are done: they wait
    /// their turn.
    #[tokio::test]
    async fn an_entry_that_finishes_late_still_comes_first() {
        let (mut source, reports) = numbers(8, 1);
        source.hold = Some((0, 5));
        let mut entries = ReadAhead::start(Arc::new(source), ROOMY);

        assert_eq!(drain(&mut entries).await, (0..8).collect::<Vec<_>>());
        entries.stop().await;
        let finished: Vec<usize> = reports.loaded.try_iter().collect();
        let position = |index| finished.iter().position(|&i| i == index).unwrap();
        assert!(position(5) < position(0), "{finished:?}");
    }

    #[tokio::test]
    async fn no_more_entries_are_started_ahead_than_allowed() {
        let (source, reports) = numbers(100, 0);
        let source = Arc::new(source);
        let limits = Limits {
            max_entries_ahead: 7,
            ..ROOMY
        };
        let mut entries = ReadAhead::start(Arc::clone(&source), limits);

        // Nothing is taken: exactly the allowed lead is started ...
        for _ in 0..7 {
            reports.probed.recv().unwrap();
        }
        // ... and every entry taken makes room for one more.
        for expected in 0..3 {
            assert_eq!(entries.next().await.unwrap(), Some(expected));
            reports.probed.recv().unwrap();
        }
        entries.stop().await;
        assert_eq!(source.probes.load(Ordering::SeqCst), 7 + 3);
    }

    #[tokio::test]
    async fn no_more_bytes_are_loaded_ahead_than_allowed() {
        // One worker loads in order, so the count is exact: three entries of 10
        // bytes fit into 35, and every entry taken makes room for one more.
        let (source, reports) = numbers(100, 10);
        let source = Arc::new(source);
        let limits = Limits {
            workers: 1,
            max_bytes_ahead: 35,
            ..ROOMY
        };
        let mut entries = ReadAhead::start(Arc::clone(&source), limits);
        for _ in 0..3 {
            reports.loaded.recv().unwrap();
        }
        for expected in 0..2 {
            assert_eq!(entries.next().await.unwrap(), Some(expected));
            reports.loaded.recv().unwrap();
        }
        entries.stop().await;
        assert_eq!(source.loads.load(Ordering::SeqCst), 3 + 2);

        // Several workers: the entry that is due may come on top of a full lead.
        let (source, reports) = numbers(100, 10);
        let source = Arc::new(source);
        let limits = Limits {
            max_bytes_ahead: 35,
            ..ROOMY
        };
        let mut entries = ReadAhead::start(Arc::clone(&source), limits);
        for _ in 0..3 {
            reports.loaded.recv().unwrap();
        }
        for expected in 0..20 {
            assert_eq!(entries.next().await.unwrap(), Some(expected));
        }
        entries.stop().await;
        let loads = source.loads.load(Ordering::SeqCst);
        assert!((20..=20 + 3 + 1).contains(&loads), "{loads}");
    }

    /// An entry heavier than the whole byte limit is loaded when it is its turn,
    /// alone.
    #[tokio::test]
    async fn an_entry_heavier_than_the_limit_is_loaded_when_it_is_due() {
        let (source, reports) = numbers(5, 1000);
        let source = Arc::new(source);
        let limits = Limits {
            max_bytes_ahead: 10,
            ..ROOMY
        };
        let mut entries = ReadAhead::start(Arc::clone(&source), limits);

        assert_eq!(reports.loaded.recv().unwrap(), 0);
        assert_eq!(entries.next().await.unwrap(), Some(0));
        assert_eq!(reports.loaded.recv().unwrap(), 1);
        entries.stop().await;
        assert_eq!(source.loads.load(Ordering::SeqCst), 2);

        let (source, _reports) = numbers(5, 1000);
        let mut entries = ReadAhead::start(Arc::new(source), limits);
        assert_eq!(drain(&mut entries).await, vec![0, 1, 2, 3, 4]);
    }

    #[tokio::test]
    async fn stopping_starts_nothing_further() {
        let (source, reports) = numbers(1000, 1);
        let source = Arc::new(source);
        let limits = Limits {
            max_entries_ahead: 4,
            ..ROOMY
        };
        let mut entries = ReadAhead::start(Arc::clone(&source), limits);
        assert_eq!(entries.next().await.unwrap(), Some(0));
        // The lead is used up again before the pipeline is stopped.
        for _ in 0..5 {
            reports.probed.recv().unwrap();
        }

        entries.stop().await;
        let started = source.probes.load(Ordering::SeqCst);
        assert_eq!(started, 5, "one taken, four ahead");
        assert!(reports.probed.try_recv().is_err());
    }

    #[tokio::test]
    async fn a_panicking_load_ends_the_entries_with_an_error() {
        let (mut source, _reports) = numbers(10, 1);
        source.panic_at = Some(3);
        let mut entries = ReadAhead::start(Arc::new(source), ROOMY);

        let mut received = Vec::new();
        let error = loop {
            match entries.next().await {
                Ok(entry) => received.push(entry.expect("entry 3 never arrives")),
                Err(error) => break error,
            }
        };
        assert!(matches!(error, CoreError::Join(_)), "{error:?}");
        // What came before the missing entry came in order.
        assert!(received.len() <= 3, "{received:?}");
        assert!(received.iter().copied().eq(0..received.len()));
        entries.stop().await;
    }
}
