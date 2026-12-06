//! Loads the entries of a list on several threads and hands them out in the order of
//! the list, loading only a bounded amount ahead of what has been taken.
//!
//! This is the concurrency behind the output generation, kept apart from what is
//! loaded: a [`Source`] says how an entry is loaded, [`read_ahead`] decides when, and
//! [`Limits`] how far ahead. The guarantees:
//!
//! - **Order.** [`Entries::next`] yields entry 0, 1, 2, … whatever order the loads
//!   finish in.
//! - **Bounded lead.** At most [`Limits::max_entries_ahead`] entries are started
//!   beyond those already taken, and the loads beyond them weigh at most
//!   [`Limits::max_bytes_ahead`] together. The one exception keeps the pipeline
//!   moving: the entry that is due next is loaded whatever it weighs, so the memory
//!   held is about the byte limit plus one entry. About: the weight is what the
//!   source announces before it loads, and a loaded entry may differ from it.
//! - **Stop.** Once the consumer is done (it returned, or it panicked), no probe and
//!   no load is started, and [`read_ahead`] returns only when those that were running
//!   have ended: after it, the source is not called any more. It therefore takes as
//!   long as the slowest of at most [`Limits::workers`] of them (a source that hangs
//!   keeps it waiting).
//! - **Threads of its own.** The source is called on up to [`Limits::workers`]
//!   threads that live as long as the call of [`read_ahead`], never on the thread of
//!   the consumer. A worker that panics, or workers of which none can be started,
//!   end the entries with an error instead of leaving the consumer waiting.

use crate::CoreError;
use std::collections::VecDeque;
use std::sync::{Condvar, Mutex, MutexGuard};

/// How an entry of the list is obtained. Both steps may block.
pub(super) trait Source: Sync {
    type Entry: Send;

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

/// Loads the entries of `source` while `consume` takes them, in order, from the
/// [`Entries`] it is given, and returns what `consume` returns. See the module
/// documentation for what is guaranteed.
pub(super) fn read_ahead<S: Source, R>(
    source: &S,
    limits: Limits,
    consume: impl FnOnce(&mut Entries<'_, S>) -> R,
) -> R {
    let shared = Shared::new(source, limits);
    let wanted = limits.workers.max(1).min(source.len());
    // The scope is what makes the stop guarantee hold by construction: it is not
    // left before every worker has ended.
    std::thread::scope(|scope| {
        let workers: Vec<_> = (0..wanted)
            .filter_map(|number| {
                std::thread::Builder::new()
                    .name(format!("cfc-read-{number}"))
                    .spawn_scoped(scope, || shared.work())
                    .map_err(|error| tracing::warn!("No thread to read files on: {error}"))
                    .ok()
            })
            .collect();
        // Fewer workers than wanted are slower; none at all never deliver.
        if wanted > 0 && workers.is_empty() {
            shared.fail("no thread could be started to read the selected files");
        }
        let result = {
            // Also when `consume` panics: the scope waits for the workers, which
            // would otherwise wait for a consumer that is gone.
            let _stop = StopOnDrop(&shared);
            consume(&mut Entries { shared: &shared })
        };
        for worker in workers {
            // A worker that panicked has reported that through `Entries::next`.
            let _ = worker.join();
        }
        result
    })
}

/// The entries of a [`Source`], in order. See the module documentation.
pub(super) struct Entries<'a, S: Source> {
    shared: &'a Shared<'a, S>,
}

impl<S: Source> Entries<'_, S> {
    /// The next entry in the order of the source; `None` after the last one. Waits
    /// until the entry has been loaded.
    pub fn next(&mut self) -> Result<Option<S::Entry>, CoreError> {
        let shared = self.shared;
        let mut state = shared.state();
        loop {
            if state.taken == shared.source.len() {
                return Ok(None);
            }
            let arrived = state
                .window
                .front_mut()
                .and_then(|slot| slot.entry.take().map(|entry| (entry, slot.bytes)));
            if let Some((entry, bytes)) = arrived {
                state.window.pop_front();
                state.taken += 1;
                state.bytes_ahead = state.bytes_ahead.saturating_sub(bytes);
                drop(state);
                shared.progress.notify_all();
                return Ok(Some(entry));
            }
            if let Some(failure) = state.failure {
                return Err(CoreError::worker_failed(failure.to_string()));
            }
            state = shared
                .head_arrived
                .wait(state)
                .unwrap_or_else(|poison| poison.into_inner());
        }
    }
}

struct Shared<'a, S: Source> {
    source: &'a S,
    limits: Limits,
    state: Mutex<State<S::Entry>>,
    /// Signalled when a worker may be able to go on: an entry was taken, or the
    /// pipeline stopped.
    progress: Condvar,
    /// Signalled when the entry that is due next has arrived, or never will.
    head_arrived: Condvar,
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
    /// Why an entry is missing for good, if one is: a worker panicked, or there is
    /// no worker.
    failure: Option<&'static str>,
}

struct Slot<T> {
    entry: Option<T>,
    bytes: u64,
}

/// Stops the pipeline when the consumer is done, however it ends.
struct StopOnDrop<'a, S: Source>(&'a Shared<'a, S>);

impl<S: Source> Drop for StopOnDrop<'_, S> {
    fn drop(&mut self) {
        self.0.stop();
    }
}

impl<'a, S: Source> Shared<'a, S> {
    fn new(source: &'a S, limits: Limits) -> Self {
        Self {
            source,
            limits,
            state: Mutex::new(State {
                taken: 0,
                started: 0,
                window: VecDeque::new(),
                bytes_ahead: 0,
                stopped: false,
                failure: None,
            }),
            progress: Condvar::new(),
            head_arrived: Condvar::new(),
        }
    }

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

    /// Ends the pipeline for good: whoever waits for an entry gets an error.
    fn fail(&self, failure: &'static str) {
        let mut state = self.state();
        state.failure = Some(failure);
        state.stopped = true;
        drop(state);
        self.progress.notify_all();
        self.head_arrived.notify_all();
    }

    fn is_stopped(&self) -> bool {
        self.state().stopped
    }

    /// The body of a worker: starts entries until none is left or the pipeline stops.
    fn work(&self) {
        let _report = ReportPanic(self);
        while let Some(index) = self.start_next() {
            // The pipeline may have stopped since the entry was claimed or admitted:
            // the source is not called any more then.
            if self.is_stopped() {
                return;
            }
            let entry = match self.source.probe(index) {
                Probed::Settled(entry) => entry,
                Probed::Weighs(bytes) => {
                    if !self.admit(index, bytes) || self.is_stopped() {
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

    /// Puts a loaded entry where [`Entries::next`] finds it.
    fn deliver(&self, index: usize, entry: S::Entry) {
        let mut state = self.state();
        if state.stopped {
            return;
        }
        let taken = state.taken;
        state.window[index - taken].entry = Some(entry);
        if index == taken {
            drop(state);
            self.head_arrived.notify_all();
        }
    }

    fn wait<'g>(&self, state: MutexGuard<'g, State<S::Entry>>) -> MutexGuard<'g, State<S::Entry>> {
        self.progress
            .wait(state)
            .unwrap_or_else(|poison| poison.into_inner())
    }
}

/// Tells the pipeline that its worker panicked, so that [`Entries::next`] ends with
/// an error instead of waiting for an entry that will not come.
struct ReportPanic<'a, S: Source>(&'a Shared<'a, S>);

impl<S: Source> Drop for ReportPanic<'_, S> {
    fn drop(&mut self) {
        if std::thread::panicking() {
            self.0.fail("a thread reading the selected files panicked");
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
        /// The loads that began, and those that returned.
        loads: AtomicUsize,
        loads_finished: AtomicUsize,
        /// The calls (probes and loads) running right now, and the most there were.
        calls_running: AtomicUsize,
        most_calls_at_once: AtomicUsize,
        probed: Mutex<mpsc::Sender<usize>>,
        load_began: Mutex<mpsc::Sender<usize>>,
        loaded: Mutex<mpsc::Sender<usize>>,
        /// `(held, until)`: the load of `held` does not return before `until` was
        /// loaded, or [`Numbers::release_held`] was called.
        hold: Option<(usize, usize)>,
        release: (Mutex<bool>, Condvar),
        panic_at: Option<usize>,
    }

    impl Numbers {
        fn release_held(&self) {
            *self.release.0.lock().unwrap() = true;
            self.release.1.notify_all();
        }

        /// Counts a call of the source for as long as the result is held.
        fn call(&self) -> impl Drop + '_ {
            struct Running<'a>(&'a AtomicUsize);
            impl Drop for Running<'_> {
                fn drop(&mut self) {
                    self.0.fetch_sub(1, Ordering::SeqCst);
                }
            }
            let running = self.calls_running.fetch_add(1, Ordering::SeqCst) + 1;
            self.most_calls_at_once.fetch_max(running, Ordering::SeqCst);
            Running(&self.calls_running)
        }
    }

    struct Reports {
        probed: mpsc::Receiver<usize>,
        load_began: mpsc::Receiver<usize>,
        loaded: mpsc::Receiver<usize>,
    }

    fn numbers(len: usize, weight: u64) -> (Numbers, Reports) {
        let (probed, probed_reports) = mpsc::channel();
        let (loaded, loaded_reports) = mpsc::channel();
        let (load_began, load_began_reports) = mpsc::channel();
        (
            Numbers {
                len,
                weight,
                probes: AtomicUsize::new(0),
                loads: AtomicUsize::new(0),
                loads_finished: AtomicUsize::new(0),
                calls_running: AtomicUsize::new(0),
                most_calls_at_once: AtomicUsize::new(0),
                probed: Mutex::new(probed),
                load_began: Mutex::new(load_began),
                loaded: Mutex::new(loaded),
                hold: None,
                release: (Mutex::new(false), Condvar::new()),
                panic_at: None,
            },
            Reports {
                probed: probed_reports,
                load_began: load_began_reports,
                loaded: loaded_reports,
            },
        )
    }

    impl Source for Numbers {
        type Entry = usize;

        fn len(&self) -> usize {
            self.len
        }

        fn probe(&self, index: usize) -> Probed<usize> {
            let _call = self.call();
            self.probes.fetch_add(1, Ordering::SeqCst);
            let _ = self.probed.lock().unwrap().send(index);
            if self.weight == 0 {
                Probed::Settled(index)
            } else {
                Probed::Weighs(self.weight)
            }
        }

        fn load(&self, index: usize) -> usize {
            let _call = self.call();
            assert_ne!(Some(index), self.panic_at, "the load that is to panic");
            self.loads.fetch_add(1, Ordering::SeqCst);
            let _ = self.load_began.lock().unwrap().send(index);
            if matches!(self.hold, Some((held, _)) if held == index) {
                let (released, changed) = &self.release;
                let mut released = released.lock().unwrap();
                while !*released {
                    released = changed.wait(released).unwrap();
                }
            }
            self.loads_finished.fetch_add(1, Ordering::SeqCst);
            let _ = self.loaded.lock().unwrap().send(index);
            // Only now, with its own end reported, does it release the held load.
            if matches!(self.hold, Some((_, until)) if until == index) {
                self.release_held();
            }
            index
        }
    }

    fn drain<S: Source>(entries: &mut Entries<'_, S>) -> Vec<S::Entry> {
        let mut all = Vec::new();
        while let Some(entry) = entries.next().unwrap() {
            all.push(entry);
        }
        all
    }

    #[test]
    fn entries_come_in_order_and_each_once() {
        for weight in [0, 1] {
            let (source, _reports) = numbers(500, weight);

            read_ahead(&source, ROOMY, |entries| {
                assert_eq!(drain(entries), (0..500).collect::<Vec<_>>());
                assert_eq!(entries.next().unwrap(), None, "the end stays the end");
            });

            assert_eq!(source.probes.load(Ordering::SeqCst), 500);
            assert_eq!(source.loads.load(Ordering::SeqCst), 500 * weight as usize);
        }
    }

    #[test]
    fn the_source_is_never_called_by_more_threads_than_there_are_workers() {
        let (source, _reports) = numbers(2000, 1);
        let limits = Limits {
            workers: 3,
            ..ROOMY
        };

        read_ahead(&source, limits, |entries| {
            assert_eq!(drain(entries).len(), 2000);
        });

        let most = source.most_calls_at_once.load(Ordering::SeqCst);
        assert!((1..=3).contains(&most), "{most}");
        assert_eq!(source.calls_running.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn an_empty_source_ends_at_once() {
        let (source, _reports) = numbers(0, 1);
        read_ahead(&source, ROOMY, |entries| {
            assert_eq!(entries.next().unwrap(), None);
        });
    }

    /// What the consumer returns is what the call returns.
    #[test]
    fn the_result_of_the_consumer_is_passed_on() {
        let (source, _reports) = numbers(3, 1);
        let sum = read_ahead(&source, ROOMY, |entries| {
            drain(entries).iter().sum::<usize>()
        });
        assert_eq!(sum, 3);
    }

    /// The first entry is still being loaded when later ones are done: they wait
    /// their turn.
    #[test]
    fn an_entry_that_finishes_late_still_comes_first() {
        let (mut source, reports) = numbers(8, 1);
        source.hold = Some((0, 5));

        read_ahead(&source, ROOMY, |entries| {
            assert_eq!(drain(entries), (0..8).collect::<Vec<_>>());
        });

        let finished: Vec<usize> = reports.loaded.try_iter().collect();
        let position = |index| finished.iter().position(|&i| i == index).unwrap();
        assert!(position(5) < position(0), "{finished:?}");
    }

    #[test]
    fn no_more_entries_are_started_ahead_than_allowed() {
        let (source, reports) = numbers(100, 0);
        let limits = Limits {
            max_entries_ahead: 7,
            ..ROOMY
        };

        read_ahead(&source, limits, |entries| {
            // Nothing is taken: exactly the allowed lead is started ...
            for _ in 0..7 {
                reports.probed.recv().unwrap();
            }
            // ... and every entry taken makes room for one more.
            for expected in 0..3 {
                assert_eq!(entries.next().unwrap(), Some(expected));
                reports.probed.recv().unwrap();
            }
        });

        assert_eq!(source.probes.load(Ordering::SeqCst), 7 + 3);
    }

    #[test]
    fn no_more_bytes_are_loaded_ahead_than_allowed() {
        // One worker loads in order, so the count is exact: three entries of 10
        // bytes fit into 35, and every entry taken makes room for one more.
        let (source, reports) = numbers(100, 10);
        let limits = Limits {
            workers: 1,
            max_bytes_ahead: 35,
            ..ROOMY
        };
        read_ahead(&source, limits, |entries| {
            for _ in 0..3 {
                reports.loaded.recv().unwrap();
            }
            for expected in 0..2 {
                assert_eq!(entries.next().unwrap(), Some(expected));
                reports.loaded.recv().unwrap();
            }
        });
        assert_eq!(source.loads.load(Ordering::SeqCst), 3 + 2);

        // Several workers: the entry that is due may come on top of a full lead.
        let (source, reports) = numbers(100, 10);
        let limits = Limits {
            max_bytes_ahead: 35,
            ..ROOMY
        };
        read_ahead(&source, limits, |entries| {
            for _ in 0..3 {
                reports.loaded.recv().unwrap();
            }
            for expected in 0..20 {
                assert_eq!(entries.next().unwrap(), Some(expected));
            }
        });
        let loads = source.loads.load(Ordering::SeqCst);
        assert!((20..=20 + 3 + 1).contains(&loads), "{loads}");
    }

    /// An entry heavier than the whole byte limit is loaded when it is its turn,
    /// alone.
    #[test]
    fn an_entry_heavier_than_the_limit_is_loaded_when_it_is_due() {
        let (source, reports) = numbers(5, 1000);
        let limits = Limits {
            max_bytes_ahead: 10,
            ..ROOMY
        };
        read_ahead(&source, limits, |entries| {
            assert_eq!(reports.loaded.recv().unwrap(), 0);
            assert_eq!(entries.next().unwrap(), Some(0));
            assert_eq!(reports.loaded.recv().unwrap(), 1);
        });
        assert_eq!(source.loads.load(Ordering::SeqCst), 2);

        let (source, _reports) = numbers(5, 1000);
        let all = read_ahead(&source, limits, drain);
        assert_eq!(all, vec![0, 1, 2, 3, 4]);
    }

    #[test]
    fn a_consumer_that_is_done_early_has_nothing_further_started() {
        let (source, reports) = numbers(1000, 1);
        let limits = Limits {
            max_entries_ahead: 4,
            ..ROOMY
        };

        read_ahead(&source, limits, |entries| {
            assert_eq!(entries.next().unwrap(), Some(0));
            // The lead is used up again before the consumer is done.
            for _ in 0..5 {
                reports.probed.recv().unwrap();
            }
        });

        let started = source.probes.load(Ordering::SeqCst);
        assert_eq!(started, 5, "one taken, four ahead");
        assert!(reports.probed.try_recv().is_err());
    }

    /// The workers are parked, waiting for the lead to shrink, when the consumer is
    /// done: they end (the call would not return otherwise) and start nothing.
    #[test]
    fn workers_that_wait_for_the_lead_end_when_the_consumer_is_done() {
        let (source, reports) = numbers(1000, 0);
        let limits = Limits {
            max_entries_ahead: 7,
            ..ROOMY
        };

        read_ahead(&source, limits, |_entries| {
            for _ in 0..7 {
                reports.probed.recv().unwrap();
            }
        });

        assert_eq!(source.probes.load(Ordering::SeqCst), 7);
        assert!(reports.probed.try_recv().is_err());
    }

    /// A consumer that panics is done as well: the workers end, and the panic is
    /// that of the consumer.
    #[test]
    fn a_panicking_consumer_ends_the_workers_and_its_panic_is_passed_on() {
        let (source, reports) = numbers(1000, 0);
        let limits = Limits {
            max_entries_ahead: 7,
            ..ROOMY
        };

        let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            read_ahead(&source, limits, |_entries| {
                for _ in 0..7 {
                    reports.probed.recv().unwrap();
                }
                panic!("the consumer gives up");
            })
        }))
        .unwrap_err();

        assert_eq!(panic.downcast_ref::<&str>(), Some(&"the consumer gives up"));
        assert_eq!(source.probes.load(Ordering::SeqCst), 7);
    }

    #[test]
    fn the_call_returns_only_when_the_load_that_is_running_has_ended() {
        let (mut source, reports) = numbers(10, 1);
        // Nothing but the test releases the load of entry 0.
        source.hold = Some((0, usize::MAX));
        let source = &source;
        // One entry ahead and none taken: whether the worker gets to see the stop
        // before or after its load has ended, there is no room for a second one.
        let limits = Limits {
            workers: 1,
            max_entries_ahead: 1,
            ..ROOMY
        };
        let (consumer_is_done, done) = mpsc::channel();

        std::thread::scope(|threads| {
            // The load is released once the consumer is done, and not before.
            threads.spawn(move || {
                done.recv().unwrap();
                source.release_held();
            });

            read_ahead(source, limits, |_entries| {
                assert_eq!(reports.load_began.recv().unwrap(), 0);
                assert_eq!(source.loads_finished.load(Ordering::SeqCst), 0);
                consumer_is_done.send(()).unwrap();
            });

            // The load was still held when the consumer was done, so this is what
            // the call has waited for.
            assert_eq!(source.loads_finished.load(Ordering::SeqCst), 1);
        });
        assert_eq!(
            source.loads.load(Ordering::SeqCst),
            1,
            "nothing further began"
        );
        assert_eq!(source.probes.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn a_panicking_load_ends_the_entries_with_an_error() {
        let (mut source, _reports) = numbers(10, 1);
        source.panic_at = Some(3);

        let (received, error) = read_ahead(&source, ROOMY, |entries| {
            let mut received = Vec::new();
            loop {
                match entries.next() {
                    Ok(entry) => received.push(entry.expect("entry 3 never arrives")),
                    Err(error) => break (received, error),
                }
            }
        });

        assert!(
            matches!(&error, CoreError::WorkerFailed { message: reason } if reason.contains("panicked")),
            "{error:?}"
        );
        // What came before the missing entry came in order.
        assert!(received.len() <= 3, "{received:?}");
        assert!(received.iter().copied().eq(0..received.len()));
    }

    /// Without a worker nothing ever arrives: the entries end with an error, as they
    /// do when no thread can be started.
    #[test]
    fn a_pipeline_that_has_failed_does_not_keep_the_consumer_waiting() {
        let (source, _reports) = numbers(10, 1);
        let shared = Shared::new(&source, ROOMY);
        shared.fail("no thread could be started");

        let error = Entries { shared: &shared }.next().unwrap_err();
        assert!(
            matches!(&error, CoreError::WorkerFailed { message: reason } if reason == "no thread could be started"),
            "{error:?}"
        );
        assert_eq!(source.probes.load(Ordering::SeqCst), 0);
    }
}
