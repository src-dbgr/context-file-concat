//! What the tests of the application layer are built from.
//!
//! Small parts that each do one thing, and a harness that puts them together:
//!
//! * [`event_channel`]: a mock [`EventProxy`] and the [`EventStream`] of what it was
//!   sent, with the ways to look at it (what has been sent, what arrives next, that
//!   nothing arrives);
//! * [`TempProject`]: a directory on disk to scan, read and write in;
//! * [`MockDialogService`]: dialogs that answer what a test tells them to;
//! * [`state_in`]: an application state with a directory loaded;
//! * [`TestHarness`]: all of the above around one shared state, for the tests of the
//!   tasks and of the command handlers.
//!
//! A test that needs something else (the dispatcher, a dialog that blocks, a proxy
//! that records) takes the parts it can use and adds its own, see `app/tests/mod.rs`.
//!
//! The integration tests (`tests/integration_tests.rs`) are another crate and see the
//! public API only; they keep a small harness of their own.

use crate::app::events::{SaveResult, UserEvent};
use crate::app::file_dialog::DialogService;
use crate::app::proxy::EventProxy;
use crate::app::shared_state::SharedState;
use crate::app::state::AppState;
use crate::app::tasks::GenerationPlan;
use crate::app::view_model::UiState;
use crate::config::{settings, AppConfig, ConfigStore};
use cfc_core::FileItem;
use std::fs;
use std::future::Future;
use std::ops::{Deref, DerefMut};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tempfile::{tempdir, TempDir};
use tokio::sync::mpsc;

/// Upper bound for waiting on something a test expects to happen, see [`within`].
/// It is only ever reached by a failing test, so it does not slow the suite down.
pub(crate) const EVENT_TIMEOUT: Duration = Duration::from_secs(10);

/// How long a test listens for events that must not be sent, see [`within`].
pub(crate) const QUIET_PERIOD: Duration = Duration::from_millis(50);

// --- Waiting --------------------------------------------------------------------------

/// Waits for `expected`, but no longer than `window`; `None` if the window has passed.
///
/// The window is not a span on the wall clock. How long the work a test waits for
/// takes there depends on the machine and on what else it is doing: the first token
/// count of a process takes about two seconds of one core in a debug build, and when
/// several copies of the suite share two cores, that work gets its turn late and in
/// small pieces. A deadline on the wall clock makes of every such wait an assumption
/// about the load of the machine, and a larger one only moves the load at which the
/// test fails.
///
/// On the single-threaded runtime (the one of a plain `#[tokio::test]`) the window is
/// therefore measured on the clock of the runtime, stopped for the wait
/// ([`tokio::time::pause`]). That clock stands still while the runtime has a task to
/// run and while work is under way on the blocking pool, which is where the
/// application does everything that is not a task (scans, searches, reads, the token
/// count, saving the configuration). It moves only when all of that has come to rest:
/// then, and at once, it jumps to the next timer. So
///
/// * a wait for something that arrives takes as long as the work takes, however long
///   that is on this machine;
/// * a wait for something that never arrives ends as soon as the application is at
///   rest and no timer of its own is pending, without the window passing in real
///   time: a failing test fails at once;
/// * a quiet period ("nothing is sent within `window`") begins when the application
///   is at rest. On the wall clock it could pass before a background task had its
///   first turn, and prove nothing.
///
/// Timers of the application (the pace at which a running scan publishes) are on
/// the same clock. During such a wait they run out when the application is at rest,
/// in their order and without the real time passing, and not while work is under way
/// on the blocking pool: a test of what a timer does beside such work has to bring
/// the two together itself.
///
/// What the stopped clock cannot see is work on a thread the runtime knows nothing of
/// (a thread of the test itself that answers later). A test that waits for such a
/// thread waits for it directly, not through this function.
///
/// On a runtime with worker threads the clock cannot be stopped, and the window is
/// real time there. A test takes that runtime when tasks have to run beside each
/// other, and waits for what it expects in a way that fits its case.
///
/// One thing the stopped clock would turn into a test that never ends: work on the
/// blocking pool that never does (a real hang). The clock does not move then, and
/// the window does not pass. A wait on the stopped clock therefore has an emergency
/// brake on the wall clock, [`EMERGENCY_BRAKE`]: when it is reached, the test fails
/// and says which test waited where. It is far beyond what any work of these tests
/// takes on a machine under load, and no part of what a test asserts.
#[track_caller]
pub(crate) fn within<F: Future>(
    window: Duration,
    expected: F,
) -> impl Future<Output = Option<F::Output>> {
    within_or_give_up(window, EMERGENCY_BRAKE, expected)
}

/// How long, on the wall clock, a wait of [`within`] and of
/// [`background_tasks_have_ended`] may last before the test is given up as hanging.
/// The slowest of these waits takes seconds with six copies of the suite on less
/// than one core.
pub(crate) const EMERGENCY_BRAKE: Duration = Duration::from_secs(120);

/// [`within`] with the emergency brake at `brake`.
#[track_caller]
fn within_or_give_up<F: Future>(
    window: Duration,
    brake: Duration,
    expected: F,
) -> impl Future<Output = Option<F::Output>> {
    let caller = std::panic::Location::caller();
    async move {
        let stopped = StoppedClock::for_this_wait();
        let wait = tokio::time::timeout(window, expected);
        if !stopped.single_threaded {
            // The window is real time here, and passes by itself.
            return wait.await.ok();
        }
        let (given_up, brake_pulled) = tokio::sync::oneshot::channel::<()>();
        let _watch = WallClockWatch::start(brake, given_up);
        tokio::select! {
            biased;
            outcome = wait => outcome.ok(),
            Ok(()) = brake_pulled => panic!(
                "{} has waited for more than {brake:?} of real time at {caller} for `{}`. \
                 The clock of the runtime is stopped for this wait and does not move while \
                 work is under way on the blocking pool: that work does not end.",
                name_of_this_test(),
                std::any::type_name::<F>(),
            ),
        }
    }
}

/// The name of the test, which is the name of its thread (the test harness names
/// the thread of every test; with `--test-threads=1` it is `main`).
fn name_of_this_test() -> String {
    let thread = std::thread::current();
    format!("the test `{}`", thread.name().unwrap_or("<unnamed thread>"))
}

/// A thread that sends on `given_up` when `brake` has passed on the wall clock,
/// unless this value has been dropped by then. A thread, because the runtime of a
/// test that hangs on the stopped clock has no timer that could run out.
struct WallClockWatch {
    /// Dropped with this value, which ends the thread.
    _wait_is_over: std::sync::mpsc::Sender<()>,
}

impl WallClockWatch {
    fn start(brake: Duration, given_up: tokio::sync::oneshot::Sender<()>) -> Self {
        let (wait_is_over, waiting) = std::sync::mpsc::channel::<()>();
        std::thread::Builder::new()
            .name("emergency-brake".to_string())
            .spawn(move || {
                if waiting.recv_timeout(brake) == Err(std::sync::mpsc::RecvTimeoutError::Timeout) {
                    // The wait may have ended in this moment; nobody listens then.
                    let _ = given_up.send(());
                }
            })
            .expect("a thread for the emergency brake");
        Self {
            _wait_is_over: wait_is_over,
        }
    }
}

/// Waits until no task of the runtime is alive but the test itself, i.e. until the
/// background tasks the test has started (through the commands it called) have
/// ended, on whichever runtime. Work on the blocking pool counts through the task
/// that waits for it.
///
/// This is for a test that has nothing to wait for but the end of that work (no
/// event tells of a configuration that has been saved). There is no deadline that
/// is part of the test: the work ends, and how long it takes is not what such a test
/// is about. Work that does not end at all fails the test at [`EMERGENCY_BRAKE`].
pub(crate) async fn background_tasks_have_ended() {
    background_tasks_have_ended_or_give_up(EMERGENCY_BRAKE).await;
}

/// [`background_tasks_have_ended`] with the emergency brake at `brake`.
async fn background_tasks_have_ended_or_give_up(brake: Duration) {
    let metrics = tokio::runtime::Handle::current().metrics();
    let started = std::time::Instant::now();
    while metrics.num_alive_tasks() > 0 {
        assert!(
            started.elapsed() < brake,
            "{} has waited for more than {brake:?} of real time for its background tasks to \
             end; still alive: {}.",
            name_of_this_test(),
            metrics.num_alive_tasks(),
        );
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
}

/// The clock of the runtime, stopped from [`StoppedClock::for_this_wait`] until this
/// value is dropped, or until the last of them is where waits overlap (a wait within
/// a wait, the waits of two tasks). Does nothing where the clock cannot be stopped (a
/// runtime with worker threads).
struct StoppedClock {
    single_threaded: bool,
}

thread_local! {
    /// How many waits of this thread hold the clock of its runtime stopped. A
    /// single-threaded runtime runs a test and its tasks on the thread of the test.
    static WAITS_ON_THE_STOPPED_CLOCK: std::cell::Cell<usize> =
        const { std::cell::Cell::new(0) };
}

impl StoppedClock {
    fn for_this_wait() -> Self {
        let single_threaded = tokio::runtime::Handle::current().runtime_flavor()
            == tokio::runtime::RuntimeFlavor::CurrentThread;
        if single_threaded {
            let others = WAITS_ON_THE_STOPPED_CLOCK.get();
            WAITS_ON_THE_STOPPED_CLOCK.set(others + 1);
            if others == 0 {
                tokio::time::pause();
            }
        }
        Self { single_threaded }
    }
}

impl Drop for StoppedClock {
    fn drop(&mut self) {
        if self.single_threaded {
            let others = WAITS_ON_THE_STOPPED_CLOCK.get() - 1;
            WAITS_ON_THE_STOPPED_CLOCK.set(others);
            if others == 0 {
                tokio::time::resume();
            }
        }
    }
}

// --- Events ---------------------------------------------------------------------------

/// A mock [`EventProxy`] for capturing the events sent to the UI.
#[derive(Clone)]
pub(crate) struct TestEventProxy {
    sender: mpsc::UnboundedSender<UserEvent>,
    /// Whether an event that nobody receives any more fails the sender.
    strict: bool,
}

impl TestEventProxy {
    /// A proxy that sends to `sender` and panics if the receiver is gone.
    pub(crate) fn new(sender: mpsc::UnboundedSender<UserEvent>) -> Self {
        Self {
            sender,
            strict: true,
        }
    }

    /// A proxy that sends to `sender` as long as somebody listens: for tests whose
    /// background work may still send when the test has finished.
    pub(crate) fn lenient(sender: mpsc::UnboundedSender<UserEvent>) -> Self {
        Self {
            sender,
            strict: false,
        }
    }
}

impl EventProxy for TestEventProxy {
    fn send_event(&self, event: UserEvent) {
        let sent = self.sender.send(event);
        if self.strict {
            sent.expect("Test receiver dropped");
        }
    }
}

/// A proxy and the stream of the events it is sent.
pub(crate) fn event_channel() -> (TestEventProxy, EventStream) {
    let (sender, receiver) = mpsc::unbounded_channel();
    (TestEventProxy::new(sender), EventStream(receiver))
}

/// [`event_channel`] with a proxy that does not mind a receiver that is gone (see
/// [`TestEventProxy::lenient`]).
pub(crate) fn lenient_event_channel() -> (TestEventProxy, EventStream) {
    let (sender, receiver) = mpsc::unbounded_channel();
    (TestEventProxy::lenient(sender), EventStream(receiver))
}

/// The events a [`TestEventProxy`] was sent. It is the receiver of the channel (and
/// can be used as such), with the questions tests ask about it.
pub(crate) struct EventStream(mpsc::UnboundedReceiver<UserEvent>);

impl Deref for EventStream {
    type Target = mpsc::UnboundedReceiver<UserEvent>;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl DerefMut for EventStream {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

impl EventStream {
    /// The events sent so far, without waiting for more. This is the way to look at
    /// the outcome of code that has run to completion (an awaited task or a
    /// synchronous function): everything it sent is already here.
    pub(crate) fn drain(&mut self) -> Vec<UserEvent> {
        std::iter::from_fn(|| self.0.try_recv().ok()).collect()
    }

    /// Waits for the next event; `None` if none arrives (which fails the test that
    /// expected one, so the waiting time does not matter).
    pub(crate) async fn next(&mut self) -> Option<UserEvent> {
        within(EVENT_TIMEOUT, self.0.recv()).await.flatten()
    }

    /// The most recent state update among the events sent so far, without waiting
    /// for more; all pending events are consumed.
    pub(crate) fn last_state_update(&mut self) -> Option<Box<UiState>> {
        self.drain()
            .into_iter()
            .filter_map(|event| match event {
                UserEvent::StateUpdate(state) => Some(state.into_ui_state()),
                _ => None,
            })
            .next_back()
    }

    /// Waits until a state update that satisfies `predicate` is sent and returns it;
    /// earlier events are consumed.
    pub(crate) async fn wait_for_state(
        &mut self,
        mut predicate: impl FnMut(&UiState) -> bool,
    ) -> Box<UiState> {
        loop {
            match self.next().await {
                Some(UserEvent::StateUpdate(ui_state)) if predicate(&ui_state) => {
                    return ui_state.into_ui_state()
                }
                Some(_) => {}
                None => panic!("Timed out waiting for the expected state update"),
            }
        }
    }

    /// Asserts that no event is sent within `window`. Background tasks get the
    /// chance to run during that time, so this also covers code that might have
    /// (wrongly) started one: the window begins when they have come to rest, see
    /// [`within`].
    #[track_caller]
    pub(crate) fn expect_no_event_within<'a>(
        &'a mut self,
        window: Duration,
        context: &'a str,
    ) -> impl Future<Output = ()> + 'a {
        let caller = std::panic::Location::caller();
        async move {
            if let Some(event) = within(window, self.0.recv()).await {
                panic!("{context} (at {caller}), got {event:?}");
            }
        }
    }
}

// --- A project on disk ----------------------------------------------------------------

/// A temporary directory that plays the project; it is removed with this value.
pub(crate) struct TempProject {
    root: PathBuf,
    _dir: TempDir,
}

impl TempProject {
    pub(crate) fn new() -> Self {
        let dir = tempdir().expect("Failed to create temp dir");
        Self {
            root: dir.path().to_path_buf(),
            _dir: dir,
        }
    }

    /// The directory, as the path the temporary directory was created with.
    pub(crate) fn root(&self) -> &Path {
        &self.root
    }

    /// Writes a file below the root, with the directories it lies in.
    pub(crate) fn create_file(&self, relative_path: &str, content: &str) -> PathBuf {
        let path = self.root.join(relative_path);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(&path, content).unwrap();
        path
    }

    /// Creates a directory below the root, with the directories it lies in.
    pub(crate) fn create_dir(&self, relative_path: &str) -> PathBuf {
        let path = self.root.join(relative_path);
        fs::create_dir_all(&path).unwrap();
        path
    }
}

// --- State ----------------------------------------------------------------------------

/// A default state (bound to no configuration file) in which `root` is the loaded
/// directory; nothing is listed yet.
pub(crate) fn state_in(root: &Path) -> AppState {
    let mut state = AppState::default();
    *state.config_mut() = AppConfig::default();
    state.current_path = root.to_string_lossy().to_string();
    state
}

/// An entry of a file list as [`TestHarness::set_initial_files`] lists it.
pub(crate) fn file_item(path: PathBuf, is_dir: bool) -> FileItem {
    FileItem {
        path,
        is_directory: is_dir,
        is_binary: false,
        size: if is_dir { 0 } else { 123 },
        depth: 1,
        parent: None,
    }
}

/// Waits until the configuration file of `store` satisfies `predicate` and returns
/// its content. Commands save in the background, so the file follows the state
/// with a delay.
pub(crate) async fn config_on_disk(
    store: &ConfigStore,
    predicate: impl Fn(&AppConfig) -> bool,
) -> AppConfig {
    let path = store.path().expect("the store is bound to a file");
    within(EVENT_TIMEOUT, async {
        loop {
            let saved = settings::load_config(path).unwrap();
            if predicate(&saved) {
                return saved;
            }
            // On the stopped clock this pause ends when the saves under way have
            // ended, see [`within`].
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    })
    .await
    .expect("the expected configuration was not saved")
}

// --- Dialogs --------------------------------------------------------------------------

/// A mock [`DialogService`] to simulate user interaction with file dialogs: every
/// dialog is answered at once, with the path the test has set (none by default, which
/// is the user cancelling).
#[derive(Default)]
pub(crate) struct MockDialogService {
    picked_folder: Mutex<Option<PathBuf>>,
    picked_file: Mutex<Option<PathBuf>>,
    saved_file: Mutex<Option<PathBuf>>,
}

impl Clone for MockDialogService {
    fn clone(&self) -> Self {
        MockDialogService {
            picked_folder: Mutex::new(self.picked_folder.lock().unwrap().clone()),
            picked_file: Mutex::new(self.picked_file.lock().unwrap().clone()),
            saved_file: Mutex::new(self.saved_file.lock().unwrap().clone()),
        }
    }
}

impl MockDialogService {
    pub(crate) fn set_pick_folder(&self, path: Option<PathBuf>) {
        *self.picked_folder.lock().unwrap() = path;
    }

    pub(crate) fn set_pick_file(&self, path: Option<PathBuf>) {
        *self.picked_file.lock().unwrap() = path;
    }

    pub(crate) fn set_save_file(&self, path: Option<PathBuf>) {
        *self.saved_file.lock().unwrap() = path;
    }
}

impl DialogService for MockDialogService {
    fn pick_directory(&self) -> Option<PathBuf> {
        self.picked_folder.lock().unwrap().clone()
    }
    fn pick_config_to_import(&self) -> Option<PathBuf> {
        self.picked_file.lock().unwrap().clone()
    }
    fn export_config_path(&self) -> Option<PathBuf> {
        self.saved_file.lock().unwrap().clone()
    }
    fn save_output_file_path(&self, _config: &AppConfig) -> Option<PathBuf> {
        self.saved_file.lock().unwrap().clone()
    }
}

// --- The harness ----------------------------------------------------------------------

/// A shared state with a temporary project as the loaded directory, a proxy whose
/// events can be looked at, and dialogs that answer what the test tells them to.
pub(crate) struct TestHarness {
    pub(crate) state: SharedState,
    pub(crate) proxy: TestEventProxy,
    pub(crate) event_rx: EventStream,
    pub(crate) dialog: Arc<MockDialogService>,
    /// The root of the project (see [`TempProject::root`]).
    pub(crate) root_path: PathBuf,
    project: TempProject,
    _config_dir: Option<TempDir>,
}

impl TestHarness {
    pub(crate) fn new() -> Self {
        let project = TempProject::new();
        let (proxy, event_rx) = event_channel();
        Self {
            state: SharedState::new(state_in(project.root())),
            proxy,
            event_rx,
            dialog: Arc::new(MockDialogService::default()),
            root_path: project.root().to_path_buf(),
            project,
            _config_dir: None,
        }
    }

    /// A harness whose configuration is kept in a file (in a directory of its own
    /// next to the project), for tests of what ends up on disk.
    pub(crate) fn with_config_file() -> (Self, ConfigStore) {
        let harness = Self::new();
        let config_dir = tempdir().expect("Failed to create the config dir");
        let (store, config) = ConfigStore::open(config_dir.path().join("config.json"));
        {
            let mut state = harness.state.lock();
            let mut with_file = AppState::new(config, store.clone());
            with_file.current_path = state.current_path.clone();
            *state = with_file;
        }
        (
            Self {
                _config_dir: Some(config_dir),
                ..harness
            },
            store,
        )
    }

    // --- The project and what is listed of it ---

    pub(crate) fn create_file(&self, relative_path: &str, content: &str) -> PathBuf {
        self.project.create_file(relative_path, content)
    }

    pub(crate) fn create_dir(&self, relative_path: &str) -> PathBuf {
        self.project.create_dir(relative_path)
    }

    /// Lists `paths` (relative to the root; a directory is one that exists on disk)
    /// as the file list, unfiltered.
    pub(crate) fn set_initial_files(&self, paths: &[&str]) {
        let mut state = self.state.lock();
        let mut items = Vec::new();
        for p_str in paths {
            let path = self.root_path.join(p_str);
            items.push(file_item(path.clone(), path.is_dir()));
        }
        state.set_full_file_list(items.clone());
        state.set_filtered_file_list(items);
    }

    /// The plan of a generation of what is selected right now, as the command
    /// that starts a generation makes it.
    pub(crate) fn plan(&self) -> GenerationPlan {
        GenerationPlan::of(&self.state.lock())
    }

    // --- What has been sent (the code under test has run to completion) ---

    /// See [`EventStream::drain`].
    pub(crate) fn drain_events(&mut self) -> Vec<UserEvent> {
        self.event_rx.drain()
    }

    /// The most recent state update among the events sent so far, without waiting
    /// for more; all pending events are consumed. This is the way to look at the
    /// outcome of code that has run to completion. For work that was handed to a
    /// background task use [`Self::wait_for_state`].
    pub(crate) fn last_state_update(&mut self) -> Option<Box<UiState>> {
        self.event_rx.last_state_update()
    }

    /// The number of state updates among the events sent so far; all pending events
    /// are consumed, and any other event fails the test.
    #[track_caller]
    pub(crate) fn state_updates_sent(&mut self) -> usize {
        self.drain_events()
            .iter()
            .inspect(|event| {
                assert!(
                    matches!(event, UserEvent::StateUpdate(_)),
                    "Only state updates expected, got {event:?}"
                )
            })
            .count()
    }

    /// Asserts that nothing has been sent since the events were last consumed.
    /// Only conclusive once the code under test has run to completion.
    #[track_caller]
    pub(crate) fn assert_no_events(&mut self, context: &str) {
        let events = self.drain_events();
        assert!(events.is_empty(), "{context}, got {events:?}");
    }

    // --- What a background task sends ---

    /// Waits for the next event; `None` if none arrives (see [`EventStream::next`]).
    pub(crate) async fn get_next_event(&mut self) -> Option<UserEvent> {
        self.event_rx.next().await
    }

    /// Waits for the next event of a task that is still running in the background,
    /// which has to arrive.
    pub(crate) async fn next_event(&mut self) -> UserEvent {
        within(EVENT_TIMEOUT, self.event_rx.recv())
            .await
            .expect("Timed out waiting for an event")
            .expect("Event channel closed")
    }

    /// The answer to a `saveFile` command, which has to be the next event.
    pub(crate) async fn next_save_result(&mut self) -> SaveResult {
        match self.get_next_event().await {
            Some(UserEvent::SaveResult(result)) => result,
            other => panic!("Expected the result of a save, got {other:?}"),
        }
    }

    /// See [`EventStream::expect_no_event_within`].
    #[track_caller]
    pub(crate) fn expect_no_event_within<'a>(
        &'a mut self,
        window: Duration,
        context: &'a str,
    ) -> impl Future<Output = ()> + 'a {
        self.event_rx.expect_no_event_within(window, context)
    }

    /// Waits until a background task sends a state update that satisfies
    /// `predicate` and returns it; earlier events are consumed.
    pub(crate) async fn wait_for_state(
        &mut self,
        predicate: impl FnMut(&UiState) -> bool,
    ) -> Box<UiState> {
        self.event_rx.wait_for_state(predicate).await
    }

    /// Waits for a scan to run and end: returns the first state update without a
    /// running scan that follows one with a running scan. Updates that were sent
    /// before the scan was announced do not count, so this does not return for a
    /// command that never started a scan (it returns `None` after the timeout).
    pub(crate) async fn wait_for_scan_completion(&mut self) -> Option<Box<UiState>> {
        let mut scan_seen = false;
        loop {
            match self.get_next_event().await? {
                UserEvent::StateUpdate(ui_state) if ui_state.is_scanning => scan_seen = true,
                UserEvent::StateUpdate(ui_state) if scan_seen => {
                    return Some(ui_state.into_ui_state())
                }
                _ => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What a slow machine does to background work, in small: work on the blocking
    /// pool that takes fifty times the window.
    const WINDOW: Duration = Duration::from_millis(2);
    const WORK: Duration = Duration::from_millis(100);

    /// A window does not pass while the work the test waits for is under way,
    /// however long that takes.
    #[tokio::test]
    async fn a_window_does_not_pass_while_blocking_work_is_under_way() {
        let work = tokio::task::spawn_blocking(|| std::thread::sleep(WORK));
        assert!(within(WINDOW, work).await.is_some());
    }

    /// The same for work in several steps, each of which a task starts when the one
    /// before it has ended (a scan in two phases, a search after a scan).
    #[tokio::test]
    async fn a_window_does_not_pass_between_the_steps_of_a_task() {
        let (proxy, mut events) = event_channel();
        tokio::spawn(async move {
            for _ in 0..3 {
                tokio::task::spawn_blocking(|| std::thread::sleep(WORK / 3))
                    .await
                    .unwrap();
                tokio::task::yield_now().await;
            }
            proxy.send_event(UserEvent::ConfigExported(true));
        });

        let event = within(WINDOW, events.recv()).await.flatten();
        assert!(matches!(event, Some(UserEvent::ConfigExported(true))));
    }

    /// A quiet period begins when the application is at rest: an event that is sent
    /// after work that outlasts the period many times over is still noticed.
    #[tokio::test]
    #[should_panic(expected = "nothing must be sent")]
    async fn a_quiet_period_begins_when_the_work_has_ended() {
        let (proxy, mut events) = event_channel();
        tokio::spawn(async move {
            tokio::task::spawn_blocking(|| std::thread::sleep(WORK))
                .await
                .unwrap();
            proxy.send_event(UserEvent::ConfigExported(true));
        });

        events
            .expect_no_event_within(WINDOW, "nothing must be sent")
            .await;
    }

    /// What never arrives is given up on once the application is at rest, without
    /// the window passing in real time: the hour of this test is over at once.
    #[tokio::test]
    async fn a_wait_for_nothing_ends_when_the_application_is_at_rest() {
        let (_proxy, mut events) = event_channel();
        tokio::spawn(async {
            tokio::task::spawn_blocking(|| std::thread::sleep(WORK))
                .await
                .unwrap();
        });

        let started = std::time::Instant::now();
        let hour = Duration::from_secs(3600);
        assert!(within(hour, events.recv()).await.is_none());
        assert!(started.elapsed() >= WORK, "the work was waited for");
    }

    /// The clock runs again after a wait, and a wait within a wait leaves it to the
    /// outer one.
    #[tokio::test]
    async fn the_clock_is_stopped_for_the_wait_only() {
        let nested = within(WINDOW, async {
            within(WINDOW, std::future::ready(())).await;
            // Still stopped: this pause would outlast the window on a running clock.
            tokio::task::spawn_blocking(|| std::thread::sleep(WINDOW * 5))
                .await
                .unwrap();
        });
        assert!(nested.await.is_some());

        let before = tokio::time::Instant::now();
        std::thread::sleep(WINDOW);
        assert!(before.elapsed() >= WINDOW, "the clock is running");
    }

    /// Blocking work that never ends, as long as the test holds `_blocked`.
    fn work_that_hangs() -> (tokio::task::JoinHandle<()>, std::sync::mpsc::Sender<()>) {
        let (blocked, release) = std::sync::mpsc::channel::<()>();
        let work = tokio::task::spawn_blocking(move || {
            // Ends when the sender is dropped, i.e. when the test has failed: the
            // runtime of a test waits for its blocking work when it is dropped.
            let _ = release.recv();
        });
        (work, blocked)
    }

    /// Work on the blocking pool that hangs keeps the stopped clock from moving, so
    /// the window never passes. The emergency brake ends the wait on the wall clock,
    /// and says which test waited where and for what.
    #[tokio::test]
    #[should_panic(
        expected = "the test `app::test_support::tests::a_wait_for_work_that_hangs_is_given_up` \
                    has waited for more than 50ms of real time at "
    )]
    async fn a_wait_for_work_that_hangs_is_given_up() {
        let (work, _blocked) = work_that_hangs();
        let brake = Duration::from_millis(50);
        // A window of a millisecond: on a clock that ran, it would have passed.
        within_or_give_up(WINDOW / 2, brake, work).await;
    }

    /// The same brake for the wait for the end of background tasks.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[should_panic(
        expected = "has waited for more than 50ms of real time for its background \
                               tasks to end; still alive: 1."
    )]
    async fn a_wait_for_tasks_that_hang_is_given_up() {
        let (work, _blocked) = work_that_hangs();
        tokio::spawn(async move { work.await.unwrap() });
        background_tasks_have_ended_or_give_up(Duration::from_millis(50)).await;
    }

    /// The end of background work is waited for without a deadline, on both runtimes.
    async fn the_work_has_ended_after_the_wait() {
        let ended = Arc::new(Mutex::new(false));
        let work = ended.clone();
        tokio::spawn(async move {
            tokio::task::spawn_blocking(|| std::thread::sleep(WORK))
                .await
                .unwrap();
            *work.lock().unwrap() = true;
        });

        background_tasks_have_ended().await;

        assert!(*ended.lock().unwrap());
    }

    #[tokio::test]
    async fn background_tasks_are_waited_for_on_the_single_threaded_runtime() {
        the_work_has_ended_after_the_wait().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn background_tasks_are_waited_for_with_worker_threads() {
        the_work_has_ended_after_the_wait().await;
    }

    /// Where the clock cannot be stopped, the window is real time: it passes while
    /// the work is under way (which, for this test, is until the window has passed).
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn with_worker_threads_a_window_is_real_time() {
        let (window_has_passed, release) = std::sync::mpsc::channel::<()>();
        let mut work = tokio::task::spawn_blocking(move || release.recv().unwrap());

        assert!(within(WINDOW, &mut work).await.is_none());

        window_has_passed.send(()).unwrap();
        work.await.unwrap();
    }
}
