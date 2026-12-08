//! "Only changed files": against repositories that are made for the test
//! (`cfc_test_support::repository`, which skips a test where there is no git, unless
//! the machine is CI), and against a lister that answers what a test tells it to
//! where the order of things matters.
//!
//! Git is asked by the core, in the process of the tests, so the configuration of
//! the user of the machine is the one git reads: the core keeps it from its own
//! tests (`#[cfg(test)]` where it builds the command), which is no seam another
//! package can reach, and the environment of a test process is not one test's to
//! change. The tests therefore assert nothing that configuration can touch. What
//! decides about a tracked file is the repository alone, which is made without the
//! machine's configuration (`Repository::init`); renames are found because the core
//! asks for them by name; and the one thing a global ignore file decides, whether a
//! new file is untracked or ignored, is asked of files no usual one names (`*.rs`).

use super::*;
use crate::app::commands::{
    add_ignore_pattern, cancel_generation, clear_directory, generate_preview, rescan_directory,
    set_changed_files, toggle_selection, ChangedFilesPayload, IgnorePatternPayload,
};
use crate::app::events::{GenerationSummary, UserEvent};
use crate::app::test_support::{TestHarness, QUIET_PERIOD};
use crate::app::view_model::UiState;
use cfc_test_support::repository::Repository;
use std::sync::Mutex;
use tokio::sync::oneshot;

/// The settings with the switch on.
fn changed(since: &str, include_diff: bool) -> ChangedFilesSettings {
    ChangedFilesSettings {
        enabled: true,
        since: since.to_string(),
        include_diff,
    }
}

/// A project that is a repository with one commit:
///
/// ```text
/// a.txt  b.txt  gone.txt  old.txt  sub/c.txt
/// ```
///
/// and then, not committed: `a.txt` has another content, `gone.txt` is deleted,
/// `old.txt` is renamed to `new.txt`, and `sub/n.rs` is new and not added.
/// `None` where there is no git.
fn project_with_changes() -> Option<(TestHarness, Repository)> {
    let harness = TestHarness::new();
    let repository = Repository::init(&harness.root_path)?;
    for (path, content) in [
        ("a.txt", "one\n"),
        ("b.txt", "two\n"),
        ("gone.txt", "three\n"),
        ("old.txt", "four\nfive\nsix\n"),
        ("sub/c.txt", "seven\n"),
    ] {
        repository.write(path, content);
    }
    repository.commit_all("first");

    repository.write("a.txt", "one\nand more\n");
    std::fs::remove_file(harness.root_path.join("gone.txt")).unwrap();
    repository.git(&["mv", "old.txt", "new.txt"]);
    repository.write("sub/n.rs", "new\n");

    harness.set_initial_files(&["a.txt", "b.txt", "new.txt", "sub", "sub/c.txt", "sub/n.rs"]);
    Some((harness, repository))
}

/// Sets "only changed files" as the command of the UI does, which asks git.
fn ask(harness: &TestHarness, settings: ChangedFilesSettings) {
    set_changed_files(
        ChangedFilesPayload {
            enabled: Some(settings.enabled),
            since: Some(Revision::try_from(settings.since).expect("a revision")),
            include_diff: Some(settings.include_diff),
        },
        harness.proxy.clone(),
        harness.state.clone(),
    );
}

/// Waits for the snapshot that brings the outcome of a question: git is no longer
/// asked, and there is an answer or a reason.
async fn outcome(harness: &mut TestHarness) -> Box<UiState> {
    harness
        .wait_for_state(|state| {
            let view = &state.changed_files;
            !view.is_pending && (view.summary.is_some() || view.error.is_some())
        })
        .await
}

/// The rows of a snapshot as `name` or `name (kind)` or `name (kind, from)`.
fn rows(state: &UiState) -> Vec<String> {
    state
        .rows
        .iter()
        .map(|row| match &row.change {
            None => row.name.clone(),
            Some(RowChange {
                kind,
                renamed_from: None,
            }) => format!("{} ({kind})", row.name),
            Some(RowChange {
                kind,
                renamed_from: Some(from),
            }) => format!("{} ({kind}, {from})", row.name),
        })
        .collect()
}

#[tokio::test]
async fn the_tree_is_that_of_the_changed_files_and_the_selection_follows() {
    let Some((mut harness, _repository)) = project_with_changes() else {
        return;
    };
    // Selected by the user before, and not changed: a document of the changed
    // files would not hold it.
    let unchanged = harness.root_path.join("b.txt");
    harness.state.lock().selected_files.insert(unchanged);

    ask(&harness, changed("", false));

    // The command answers at once: the settings, and that git is being asked.
    let asking = harness.last_state_update().expect("an answer at once");
    assert!(asking.changed_files.enabled && asking.changed_files.is_pending);
    assert_eq!(asking.changed_files.summary, None);
    // a.txt, b.txt, new.txt and sub, which is closed.
    assert_eq!(
        asking.rows_total, 4,
        "the list stays until git has answered"
    );

    let state = outcome(&mut harness).await;
    assert_eq!(
        rows(&state),
        [
            "sub",
            "n.rs (untracked)",
            "a.txt (modified)",
            "new.txt (renamed, old.txt)"
        ]
    );
    assert_eq!(
        state.changed_files.summary,
        Some(ChangedFilesSummary {
            added: 0,
            modified: 1,
            renamed: 1,
            untracked: 1,
            deleted: 1,
            deleted_files: vec!["gone.txt".to_string()],
            left_out: 0,
        })
    );
    assert_eq!(state.changed_files.error, None);
    assert_eq!(state.selected_files_count, 3);
    assert_eq!(state.status_message, "4 changed files, 1 of them deleted.");
    // The directory of a changed file is open.
    assert!(state.row_named("sub").unwrap().is_expanded);
    assert!(harness.state.lock().changed_files_filter().is_some());
}

/// A look at the changed files costs no selection: what was selected before is
/// selected again when the switch goes off.
#[tokio::test]
async fn switching_it_off_brings_the_list_and_the_selection_back() {
    let Some((mut harness, _repository)) = project_with_changes() else {
        return;
    };
    let before = harness.root_path.join("b.txt");
    harness.state.lock().selected_files.insert(before.clone());
    ask(&harness, changed("", false));
    assert_eq!(outcome(&mut harness).await.selected_files_count, 3);

    ask(
        &harness,
        ChangedFilesSettings {
            enabled: false,
            since: String::new(),
            include_diff: false,
        },
    );

    let state = harness.last_state_update().expect("an answer at once");
    assert_eq!(state.changed_files, ChangedFilesView::default());
    // Everything again; `sub` stays open.
    assert_eq!(
        rows(&state),
        ["sub", "c.txt", "n.rs", "a.txt", "b.txt", "new.txt"]
    );
    assert!(state.rows.iter().all(|row| row.change.is_none()));
    let selected: Vec<PathBuf> = harness
        .state
        .lock()
        .selected_files
        .iter()
        .cloned()
        .collect();
    assert_eq!(selected, [before]);
    harness
        .expect_no_event_within(QUIET_PERIOD, "Git is not asked with the switch off")
        .await;
}

#[tokio::test]
async fn the_changes_are_told_from_the_revision_that_is_named() {
    let harness = TestHarness::new();
    let Some(repository) = Repository::init(&harness.root_path) else {
        return;
    };
    let mut harness = harness;
    repository.write("a.txt", "one\n");
    repository.write("b.txt", "two\n");
    repository.commit_all("first");
    repository.git(&["tag", "v1"]);
    repository.git(&["checkout", "--quiet", "-b", "work"]);
    repository.write("b.txt", "two, reworked\n");
    repository.commit_all("second");
    harness.set_initial_files(&["a.txt", "b.txt"]);

    // Nothing differs from the last commit.
    ask(&harness, changed("", false));
    let state = outcome(&mut harness).await;
    assert!(state.rows.is_empty());
    assert_eq!(state.status_message, "No changed files.");
    assert_eq!(state.selected_files_count, 0);

    // What was committed since the branch left `main` is a change; so it is since
    // the tag. The text is the user's and is trimmed.
    for since in ["main", " v1 "] {
        ask(&harness, changed(since, false));
        let state = outcome(&mut harness).await;
        assert_eq!(state.changed_files.since, since.trim());
        assert_eq!(rows(&state), ["b.txt (modified)"], "since {since:?}");
        assert_eq!(state.status_message, "1 changed file.");
        assert_eq!(state.selected_files_count, 1);
    }
}

#[tokio::test]
async fn a_revision_that_names_no_commit_is_said_and_leaves_the_list_as_it_is() {
    let Some((mut harness, _repository)) = project_with_changes() else {
        return;
    };
    ask(&harness, changed("no-such-branch", true));

    let state = outcome(&mut harness).await;
    let failure = state.changed_files.error.clone().expect("a reason");
    assert_eq!(failure.kind, FailureKind::InvalidRevision);
    let error = failure.message.as_str();
    assert!(error.contains("`no-such-branch`"), "{error}");
    assert_eq!(state.changed_files.summary, None);
    // Not filtered: "git failed" is not "nothing has changed".
    assert_eq!(rows(&state), ["sub", "a.txt", "b.txt", "new.txt"]);
    assert_eq!(state.selected_files_count, 0);
    assert_eq!(
        state.status_message,
        format!("Changed files not available: {error}")
    );
    assert!(
        harness
            .drain_events()
            .iter()
            .all(|event| !matches!(event, UserEvent::ShowError(_))),
        "the reason is part of the state, beside the switch"
    );

    // The revision corrected: the reason is gone with the question, not later.
    ask(&harness, changed("HEAD", true));
    let asking = harness.last_state_update().expect("an answer at once");
    assert_eq!(asking.changed_files.error, None);
    let state = outcome(&mut harness).await;
    assert_eq!(state.changed_files.error, None);
    assert!(rows(&state).contains(&"a.txt (modified)".to_string()));
    assert!(!rows(&state).contains(&"b.txt".to_string()));
}

#[tokio::test]
async fn a_directory_that_lies_in_no_repository_is_said() {
    let mut harness = TestHarness::new();
    harness.create_file("a.txt", "one\n");
    harness.set_initial_files(&["a.txt"]);
    if !cfc_test_support::repository::available() {
        return;
    }
    // The temporary directory of a test could lie in a repository of the machine;
    // the test has nothing to say there.
    let above = cfc_test_support::repository::at_no_home("git")
        .current_dir(&harness.root_path)
        .args(["rev-parse", "--show-toplevel"])
        .output()
        .is_ok_and(|output| output.status.success());
    if above {
        return;
    }

    ask(&harness, changed("", false));

    let state = outcome(&mut harness).await;
    let failure = state.changed_files.error.clone().expect("a reason");
    assert_eq!(failure.kind, FailureKind::Git);
    assert!(failure.message.contains("repository"), "{failure:?}");
    assert_eq!(state.changed_files.summary, None);
    assert_eq!(rows(&state), ["a.txt"]);
}

/// A scan that completes has another list, and what has changed may be another
/// thing by then: git is asked again, as the content search is repeated.
#[tokio::test]
async fn a_scan_that_completes_asks_git_again() {
    let Some((mut harness, repository)) = project_with_changes() else {
        return;
    };
    ask(&harness, changed("", false));
    assert_eq!(outcome(&mut harness).await.selected_files_count, 3);

    // Since then: `b.txt` has changed, and there is a file the list did not have.
    repository.write("b.txt", "two\nand more\n");
    repository.write("fresh.rs", "fresh\n");
    harness.drain_events();
    rescan_directory(harness.proxy.clone(), harness.state.clone());

    let state = harness
        .wait_for_state(|state| {
            !state.is_scanning
                && !state.changed_files.is_pending
                && state
                    .changed_files
                    .summary
                    .as_ref()
                    .is_some_and(|s| s.modified == 2)
        })
        .await;
    assert_eq!(
        rows(&state),
        [
            "sub",
            "n.rs (untracked)",
            "a.txt (modified)",
            "b.txt (modified)",
            "fresh.rs (untracked)",
            "new.txt (renamed, old.txt)"
        ]
    );
    assert_eq!(state.selected_files_count, 5);
    assert!(state.is_fully_scanned);
}

/// The filter is one of the list: items a scan adds while the tree is that of the
/// changed files are held against the answer like the ones that were there.
#[tokio::test]
async fn the_filters_know_when_the_answer_is_another_one() {
    let mut harness = harness_with(&["a.txt", "b.txt"]);
    let lister = HeldLister::default();
    apply_settings(
        changed("", false),
        harness.proxy.clone(),
        harness.state.clone(),
        lister.clone(),
    );
    lister.question(0).await;
    // No answer yet: no filter.
    let before = filtering::FilterInputs::of(&harness.state.lock());
    assert!(before.lets_everything_through());
    lister.answer(modified(&harness, &["a.txt"]));
    outcome(&mut harness).await;

    let state = harness.state.lock();
    assert!(!before.is_current(&state), "there is an answer now");
    let with_answer = filtering::FilterInputs::of(&state);
    assert!(with_answer.is_current(&state) && !with_answer.lets_everything_through());
    assert!(!with_answer.filters_like(&before));
    let filtered = with_answer.apply(&state.shared_full_file_list());
    assert_eq!(filtered.len(), 1);
    assert_eq!(filtered[0].path, harness.root_path.join("a.txt"));
}

/// A changed file no document embeds (it is beyond the size limit, and a scan
/// does not list it) is no row to expect: it is counted apart.
#[tokio::test]
async fn a_changed_file_beyond_the_size_limit_is_counted_apart() {
    let Some((mut harness, repository)) = project_with_changes() else {
        return;
    };
    harness.state.lock().config_mut().max_file_size_mb = 1;
    repository.write("large.rs", "x".repeat(1024 * 1024 + 1));

    ask(&harness, changed("", false));

    let state = outcome(&mut harness).await;
    let summary = state.changed_files.summary.clone().expect("an answer");
    assert_eq!((summary.untracked, summary.left_out), (1, 1));
    assert!(state.row_named("large.rs").is_none());
    assert_eq!(state.selected_files_count, 3);
    assert_eq!(state.status_message, "5 changed files, 1 of them deleted.");
}

/// What an ignore pattern hides is no changed file of the tree either: a pattern
/// that is added asks git again.
#[tokio::test]
async fn an_added_ignore_pattern_asks_git_again() {
    let Some((mut harness, _repository)) = project_with_changes() else {
        return;
    };
    ask(&harness, changed("", false));
    assert_eq!(
        outcome(&mut harness)
            .await
            .changed_files
            .summary
            .unwrap()
            .modified,
        1
    );

    add_ignore_pattern(
        IgnorePatternPayload {
            pattern: "/a.txt".to_string(),
        },
        harness.proxy.clone(),
        harness.state.clone(),
    )
    .await;

    // The command is answered with the question under way.
    let state = harness
        .wait_for_state(|state| !state.changed_files.is_pending)
        .await;
    let summary = state.changed_files.summary.clone().expect("an answer");
    assert_eq!(
        (summary.modified, summary.renamed, summary.deleted),
        (0, 1, 1)
    );
    assert_eq!(
        rows(&state),
        ["sub", "n.rs (untracked)", "new.txt (renamed, old.txt)"]
    );
}

/// Only files that are gone: there is no row to select, and a document says what
/// is gone all the same.
#[tokio::test]
async fn a_document_of_nothing_but_deleted_files_names_them() {
    let harness = TestHarness::new();
    let Some(repository) = Repository::init(&harness.root_path) else {
        return;
    };
    let mut harness = harness;
    repository.write("stays.txt", "one\n");
    repository.write("gone.txt", "three\n");
    repository.commit_all("first");
    std::fs::remove_file(harness.root_path.join("gone.txt")).unwrap();
    harness.set_initial_files(&["stays.txt"]);

    ask(&harness, changed("", true));
    let state = outcome(&mut harness).await;
    assert!(state.rows.is_empty());
    assert_eq!(state.selected_files_count, 0);
    assert_eq!(state.changed_files.summary.clone().unwrap().deleted, 1);

    let (document, _, _) = generated(&mut harness).await;
    assert!(document.contains("gone.txt"), "{document}");
    assert!(document.contains("-three"), "{document}");
    assert!(!document.contains("one\n"), "{document}");
}

#[test]
fn a_revision_is_short_text_without_control_characters() {
    let revision = |text: &str| Revision::try_from(text.to_string());
    for text in [
        "",
        "main",
        " v1.2.0 ",
        "HEAD~3",
        "feature/über",
        "@{upstream}",
    ] {
        assert!(revision(text).is_ok(), "{text:?}");
    }
    assert_eq!(revision(" main ").unwrap().trimmed(), "main");
    assert!(revision(&"x".repeat(MAX_REVISION_CHARS)).is_ok());
    assert!(revision(&"x".repeat(MAX_REVISION_CHARS + 1)).is_err());
    for text in ["main\n", "a\tb", "a\u{0}b", "a\u{7f}", "a\u{85}b"] {
        assert!(revision(text).is_err(), "{text:?}");
    }
}

// --- A lister that answers what the test tells it to --------------------------------

type Answers = Arc<Mutex<Vec<(ChangeRequest, oneshot::Sender<ChangeOutcome>)>>>;

/// Keeps every question open until the test answers it.
#[derive(Clone, Default)]
struct HeldLister {
    asked: Answers,
}

impl ChangeLister for HeldLister {
    async fn changed_files(&self, request: ChangeRequest) -> ChangeOutcome {
        let (answer, answered) = oneshot::channel();
        self.asked.lock().unwrap().push((request, answer));
        answered.await.unwrap_or(Err(CoreError::Cancelled))
    }
}

impl HeldLister {
    /// The question that was asked `nth`, once it has been asked.
    async fn question(&self, nth: usize) -> ChangeRequest {
        // The task that asks has been spawned; it asks at its first turn.
        for _ in 0..1000 {
            if let Some((request, _)) = self.asked.lock().unwrap().get(nth) {
                return request.clone();
            }
            tokio::task::yield_now().await;
        }
        panic!("the question {nth} was not asked");
    }

    /// Answers the question that was asked first and is still open.
    fn answer(&self, outcome: ChangeOutcome) {
        let (_, answer) = self.asked.lock().unwrap().remove(0);
        let _ = answer.send(outcome);
    }
}

fn harness_with(files: &[&str]) -> TestHarness {
    let harness = TestHarness::new();
    for file in files {
        harness.create_file(file, "text\n");
    }
    harness.set_initial_files(files);
    harness
}

fn modified(harness: &TestHarness, files: &[&str]) -> ChangeOutcome {
    let paths: Vec<PathBuf> = files
        .iter()
        .map(|file| harness.root_path.join(file))
        .collect();
    let files: Vec<_> = paths
        .iter()
        .map(|path| (path.as_path(), ChangeKind::Modified, None))
        .collect();
    Ok(ChangedFilesAnswer::for_test(&files))
}

#[tokio::test]
async fn git_that_cannot_be_started_is_said_like_any_failure() {
    let mut harness = harness_with(&["a.txt"]);
    let lister = HeldLister::default();
    apply_settings(
        changed("", false),
        harness.proxy.clone(),
        harness.state.clone(),
        lister.clone(),
    );
    let question = lister.question(0).await;
    assert_eq!(question.root, harness.root_path);
    assert_eq!(
        question.ignore_patterns,
        harness.state.lock().config().ignore_patterns
    );

    lister.answer(Err(CoreError::Git {
        path: harness.root_path.clone(),
        message: "git could not be started: No such file or directory".to_string(),
    }));

    let state = outcome(&mut harness).await;
    assert_eq!(
        state.changed_files.error,
        Some(ChangedFilesFailure {
            kind: FailureKind::Git,
            message: "git could not be started: No such file or directory".to_string(),
        })
    );
    assert_eq!(rows(&state), ["a.txt"]);
}

#[tokio::test]
async fn a_question_supersedes_the_one_before_it() {
    let mut harness = harness_with(&["a.txt", "b.txt"]);
    let lister = HeldLister::default();
    let (proxy, shared) = (harness.proxy.clone(), harness.state.clone());
    let asked_of = lister.clone();
    let ask =
        move |settings| apply_settings(settings, proxy.clone(), shared.clone(), asked_of.clone());

    ask(changed("", false));
    let first = lister.question(0).await;
    ask(changed("main", false));
    let second = lister.question(1).await;

    // Whoever asks git for the first question is told to stop.
    assert!(first.cancellation.is_cancelled());
    assert!(!second.cancellation.is_cancelled());
    assert_eq!(first.changes.since, None);
    assert_eq!(second.changes.since.as_deref(), Some("main"));
    // The diff is fetched when a document is built, not to list the files.
    assert!(!second.changes.diff);

    // The answers arrive in the other order: only the second one counts.
    harness.drain_events();
    lister.asked.lock().unwrap().swap(0, 1);
    lister.answer(modified(&harness, &["b.txt"]));
    let state = outcome(&mut harness).await;
    assert_eq!(rows(&state), ["b.txt (modified)"]);
    lister.answer(modified(&harness, &["a.txt"]));
    harness
        .expect_no_event_within(
            QUIET_PERIOD,
            "The answer to an outdated question is dropped",
        )
        .await;
    assert_eq!(harness.state.lock().selected_files.len(), 1);
}

#[tokio::test]
async fn only_another_question_asks_git_again() {
    let mut harness = harness_with(&["a.txt"]);
    let lister = HeldLister::default();
    let (proxy, shared) = (harness.proxy.clone(), harness.state.clone());
    let asked_of = lister.clone();
    let ask =
        move |settings| apply_settings(settings, proxy.clone(), shared.clone(), asked_of.clone());
    ask(changed("main", false));
    lister.question(0).await;

    // The same settings again while git is asked, and the diff switched on: git
    // has nothing new to say, and each is answered with a snapshot.
    harness.drain_events();
    ask(changed("main", false));
    ask(changed("main", true));
    assert_eq!(harness.state_updates_sent(), 2);
    assert_eq!(lister.asked.lock().unwrap().len(), 1);

    lister.answer(modified(&harness, &["a.txt"]));
    let state = outcome(&mut harness).await;
    assert!(state.changed_files.include_diff);

    // And with the answer there.
    ask(changed("main", false));
    assert_eq!(harness.state_updates_sent(), 1);
    assert_eq!(lister.asked.lock().unwrap().len(), 0);
    assert!(harness.state.lock().changed_files_filter().is_some());

    // Another revision is another question.
    ask(changed("v1", false));
    assert_eq!(
        lister.question(0).await.changes.since.as_deref(),
        Some("v1")
    );
}

#[tokio::test]
async fn switching_it_off_while_git_is_asked_ends_the_question() {
    let mut harness = harness_with(&["a.txt", "b.txt"]);
    let lister = HeldLister::default();
    apply_settings(
        changed("", false),
        harness.proxy.clone(),
        harness.state.clone(),
        lister.clone(),
    );
    let question = lister.question(0).await;

    apply_settings(
        ChangedFilesSettings::default(),
        harness.proxy.clone(),
        harness.state.clone(),
        lister.clone(),
    );

    assert!(question.cancellation.is_cancelled());
    let state = harness.last_state_update().expect("an answer at once");
    assert_eq!(state.changed_files, ChangedFilesView::default());
    lister.answer(modified(&harness, &["a.txt"]));
    harness
        .expect_no_event_within(QUIET_PERIOD, "An answer nobody waits for is dropped")
        .await;
    assert_eq!(harness.state.lock().changed_files_answer(), None);
}

#[tokio::test]
async fn closing_the_directory_ends_the_question_and_resets_the_settings() {
    let mut harness = harness_with(&["a.txt"]);
    let lister = HeldLister::default();
    apply_settings(
        changed("main", true),
        harness.proxy.clone(),
        harness.state.clone(),
        lister.clone(),
    );
    let question = lister.question(0).await;

    clear_directory(harness.proxy.clone(), harness.state.clone());

    assert!(question.cancellation.is_cancelled());
    let state = harness.last_state_update().expect("an answer at once");
    assert_eq!(state.changed_files, ChangedFilesView::default());

    // Without a directory there is nothing the settings could apply to.
    apply_settings(
        changed("main", true),
        harness.proxy.clone(),
        harness.state.clone(),
        lister.clone(),
    );
    let state = harness.last_state_update().expect("an answer at once");
    assert_eq!(state.changed_files, ChangedFilesView::default());
    assert_eq!(lister.asked.lock().unwrap().len(), 1, "git is not asked");
}

#[tokio::test]
async fn a_file_the_user_has_deselected_stays_deselected_when_git_is_asked_again() {
    let mut harness = harness_with(&["a.txt", "b.txt", "c.txt"]);
    let lister = HeldLister::default();
    let ask_again = |harness: &TestHarness| {
        start_changed_files_query(
            &mut harness.state.lock(),
            harness.proxy.clone(),
            harness.state.clone(),
            lister.clone(),
        )
    };
    apply_settings(
        changed("", false),
        harness.proxy.clone(),
        harness.state.clone(),
        lister.clone(),
    );
    lister.question(0).await;
    lister.answer(modified(&harness, &["a.txt", "b.txt"]));
    assert_eq!(outcome(&mut harness).await.selected_files_count, 2);

    toggle_selection(
        harness.root_path.join("a.txt"),
        harness.proxy.clone(),
        harness.state.clone(),
    );
    harness.drain_events();

    // Asked again (a scan has completed): `c.txt` has changed since, `b.txt` no
    // longer differs.
    ask_again(&harness);
    lister.question(0).await;
    lister.answer(modified(&harness, &["a.txt", "c.txt"]));
    let state = outcome(&mut harness).await;
    assert_eq!(rows(&state), ["a.txt (modified)", "c.txt (modified)"]);
    let selected: Vec<PathBuf> = harness
        .state
        .lock()
        .selected_files
        .iter()
        .cloned()
        .collect();
    assert_eq!(selected, [harness.root_path.join("c.txt")]);
}

/// An edit names what the user has changed; everything else stays as the host
/// has it. An edit that is based on a snapshot from before another edit therefore
/// cannot take that one back.
#[tokio::test]
async fn an_edit_changes_what_it_names_and_nothing_else() {
    let mut harness = harness_with(&["a.txt"]);
    let lister = HeldLister::default();
    let (proxy, shared) = (harness.proxy.clone(), harness.state.clone());
    let asked_of = lister.clone();
    let edit = move |change: SettingsChange| {
        apply_settings(change, proxy.clone(), shared.clone(), asked_of.clone())
    };
    let settings = |harness: &TestHarness| harness.state.lock().changed_files_settings().clone();

    edit(SettingsChange {
        enabled: Some(true),
        ..Default::default()
    });
    lister.question(0).await;
    edit(SettingsChange {
        since: Some("main".to_string()),
        ..Default::default()
    });
    // The click on the checkbox right after the revision was typed: it says
    // nothing about the revision.
    edit(SettingsChange {
        include_diff: Some(true),
        ..Default::default()
    });

    assert_eq!(settings(&harness), changed("main", true));
    assert_eq!(
        lister.question(1).await.changes.since.as_deref(),
        Some("main")
    );
    assert_eq!(
        lister.asked.lock().unwrap().len(),
        2,
        "the diff asks nothing"
    );

    edit(SettingsChange {
        enabled: Some(false),
        ..Default::default()
    });
    assert_eq!(
        settings(&harness),
        ChangedFilesSettings {
            enabled: false,
            ..changed("main", true)
        }
    );
    // An edit of nothing is answered like any other.
    harness.drain_events();
    edit(SettingsChange::default());
    assert_eq!(harness.state_updates_sent(), 1);
}

/// An edit of nothing changes nothing: the UI keeps its place in the list.
#[tokio::test]
async fn an_edit_of_nothing_leaves_the_view_of_the_tree_alone() {
    let mut harness = harness_with(&["a.txt", "b.txt", "c.txt"]);
    let lister = HeldLister::default();
    let scrolled = |harness: &TestHarness| {
        let mut state = harness.state.lock();
        state
            .tree_view
            .set_viewport(crate::app::view_model::Viewport::new(1, 2));
    };
    let edit_nothing = |harness: &mut TestHarness| {
        apply_settings(
            SettingsChange::default(),
            harness.proxy.clone(),
            harness.state.clone(),
            lister.clone(),
        );
        harness.last_state_update().expect("an answer").rows_start
    };

    // With the switch off, ...
    scrolled(&harness);
    assert_eq!(edit_nothing(&mut harness), 1);
    assert!(lister.asked.lock().unwrap().is_empty());

    // ... and with an answer in force.
    apply_settings(
        changed("", false),
        harness.proxy.clone(),
        harness.state.clone(),
        lister.clone(),
    );
    lister.question(0).await;
    lister.answer(modified(&harness, &["a.txt", "b.txt", "c.txt"]));
    outcome(&mut harness).await;
    scrolled(&harness);
    assert_eq!(edit_nothing(&mut harness), 1);
    assert!(lister.asked.lock().unwrap().is_empty());
}

/// What comes back when the switch goes off is the selection the changed files
/// took the place of. Where they never did (git has failed), the selection is the
/// user's own and stays; and a list that is still being scanned takes nothing
/// away from what is given back.
#[tokio::test]
async fn the_selection_from_before_comes_back_only_for_one_that_followed_an_answer() {
    let mut harness = harness_with(&["a.txt", "b.txt", "c.txt"]);
    let lister = HeldLister::default();
    let path = |name: &str| harness.root_path.join(name);
    let (a, b, c) = (path("a.txt"), path("b.txt"), path("c.txt"));
    let (proxy, shared) = (harness.proxy.clone(), harness.state.clone());
    let asked_of = lister.clone();
    let set = move |settings: ChangedFilesSettings| {
        apply_settings(settings, proxy.clone(), shared.clone(), asked_of.clone())
    };
    let selected = |harness: &TestHarness| {
        let mut paths: Vec<PathBuf> = harness
            .state
            .lock()
            .selected_files
            .iter()
            .cloned()
            .collect();
        paths.sort();
        paths
    };
    harness.state.lock().is_fully_scanned = true;
    harness.state.lock().selected_files.insert(a.clone());

    // Git fails; the user selects by hand; the switch goes off.
    set(changed("nope", false));
    lister.question(0).await;
    lister.answer(Err(CoreError::InvalidRevision {
        revision: "nope".to_string(),
    }));
    outcome(&mut harness).await;
    harness.state.lock().selected_files.insert(c.clone());
    set(ChangedFilesSettings::default());
    assert_eq!(selected(&harness), [a.clone(), c.clone()], "the user's own");

    // With an answer the selection follows it, and what was there comes back.
    set(changed("", false));
    lister.question(0).await;
    lister.answer(modified(&harness, &["b.txt"]));
    outcome(&mut harness).await;
    assert_eq!(selected(&harness), std::slice::from_ref(&b));
    set(ChangedFilesSettings::default());
    assert_eq!(selected(&harness), [a.clone(), c.clone()]);

    // A complete list drops what it does not list any more; one that is being
    // scanned says nothing about what is not there yet.
    for (complete, expected) in [(false, vec![a.clone(), c.clone()]), (true, vec![a.clone()])] {
        set(changed("", false));
        lister.question(0).await;
        lister.answer(modified(&harness, &["b.txt"]));
        outcome(&mut harness).await;
        {
            let mut state = harness.state.lock();
            state.is_fully_scanned = complete;
            state.edit_full_file_list(|list| list.retain(|item| item.path != c));
        }
        set(ChangedFilesSettings::default());
        assert_eq!(selected(&harness), expected, "complete: {complete}");
        // For the next round: `c.txt` selected and listed again.
        let mut state = harness.state.lock();
        state.edit_full_file_list(|list| {
            list.push(crate::app::test_support::file_item(c.clone(), false))
        });
        state.selected_files.insert(c.clone());
    }
}

/// While git is asked, the selection is that of the answer before and the
/// settings are those of the question: no document is made of the two.
#[tokio::test]
async fn nothing_is_generated_while_git_is_asked() {
    let mut harness = harness_with(&["a.txt", "b.txt"]);
    let lister = HeldLister::default();
    apply_settings(
        changed("", false),
        harness.proxy.clone(),
        harness.state.clone(),
        lister.clone(),
    );
    lister.question(0).await;
    lister.answer(modified(&harness, &["a.txt"]));
    outcome(&mut harness).await;
    // Another revision: the question is open.
    apply_settings(
        changed("main", false),
        harness.proxy.clone(),
        harness.state.clone(),
        lister.clone(),
    );
    lister.question(0).await;
    harness.drain_events();

    generate_preview(harness.proxy.clone(), harness.state.clone());

    assert_eq!(
        harness.state_updates_sent(),
        1,
        "answered, and nothing else"
    );
    assert!(!harness.state.lock().is_generating());
    harness
        .expect_no_event_within(QUIET_PERIOD, "No generation was started")
        .await;

    // With the answer there, a generation starts.
    lister.answer(modified(&harness, &["b.txt"]));
    outcome(&mut harness).await;
    generate_preview(harness.proxy.clone(), harness.state.clone());
    assert!(harness.state.lock().is_generating());
    harness.state.lock().cancel_current_generation();
}

/// The selection is made of the file list, not of what the other filters show of
/// it at the moment: a document of the changed files holds them all.
#[tokio::test]
async fn the_changed_files_are_selected_whatever_the_other_filters_show() {
    let mut harness = harness_with(&["a.txt", "b.txt", "c.txt"]);
    let lister = HeldLister::default();
    {
        let mut state = harness.state.lock();
        state.set_filter_texts("a.t".to_string(), String::new(), String::new());
        filtering::apply_filter_texts(&mut state);
    }
    apply_settings(
        changed("", false),
        harness.proxy.clone(),
        harness.state.clone(),
        lister.clone(),
    );
    lister.question(0).await;
    lister.answer(modified(&harness, &["a.txt", "b.txt"]));

    let state = outcome(&mut harness).await;
    assert_eq!(rows(&state), ["a.txt (modified)"], "both filters apply");
    assert_eq!(state.selected_files_count, 2);
}

#[tokio::test]
async fn a_lister_that_panics_does_not_leave_the_ui_waiting() {
    struct Panicking;
    impl ChangeLister for Panicking {
        async fn changed_files(&self, _: ChangeRequest) -> ChangeOutcome {
            panic!("the lister panics");
        }
    }
    let mut harness = harness_with(&["a.txt"]);
    apply_settings(
        changed("", false),
        harness.proxy.clone(),
        harness.state.clone(),
        Panicking,
    );

    let state = outcome(&mut harness).await;
    assert!(state.changed_files.error.is_some());
    assert_eq!(rows(&state), ["a.txt"]);
}

// --- The document -------------------------------------------------------------------

/// Generates and returns the document with what the host says about it.
async fn generated(harness: &mut TestHarness) -> (String, usize, Option<GenerationSummary>) {
    generate_preview(harness.proxy.clone(), harness.state.clone());
    loop {
        match harness.get_next_event().await {
            Some(UserEvent::ShowGeneratedContent {
                document,
                token_count,
                summary,
            }) => break (document.text().to_string(), token_count, summary),
            Some(UserEvent::ShowError(error)) => panic!("the generation failed: {error}"),
            Some(_) => {}
            None => panic!("Timed out waiting for the generated content"),
        }
    }
}

#[tokio::test]
async fn the_document_of_the_changed_files_lists_the_changes_and_shows_the_diff_on_request() {
    let Some((mut harness, _repository)) = project_with_changes() else {
        return;
    };
    ask(&harness, changed("", false));
    outcome(&mut harness).await;

    let (document, token_count, summary) = generated(&mut harness).await;

    assert_eq!(summary, None, "no budget");
    assert!(token_count > 0);
    // The list of the changes names every changed file, the one that is gone
    // included; the blocks are those of the files that are there.
    for line in ["modified", "deleted", "renamed", "untracked"] {
        assert!(document.contains(line), "{line} in {document}");
    }
    assert!(document.contains("gone.txt"), "{document}");
    assert!(document.contains("one\nand more\n"), "{document}");
    assert!(document.contains("new\n"), "{document}");
    assert!(
        !document.contains("two\n"),
        "b.txt has not changed: {document}"
    );
    assert!(!document.contains("seven"), "sub/c.txt has not changed");
    assert!(!document.contains("diff --git"), "no diff was asked for");

    // The diff is a matter of the document: git is not asked for the list again.
    harness.drain_events();
    ask(&harness, changed("", true));
    assert_eq!(harness.state_updates_sent(), 1);
    let (document, _, _) = generated(&mut harness).await;
    assert!(document.contains("diff --git"), "{document}");
    assert!(document.contains("+and more"), "{document}");
    assert!(
        document.contains("-three"),
        "the file that is gone: {document}"
    );
}

#[tokio::test]
async fn the_document_holds_the_changed_files_that_are_selected() {
    let Some((mut harness, _repository)) = project_with_changes() else {
        return;
    };
    ask(&harness, changed("", false));
    outcome(&mut harness).await;
    toggle_selection(
        harness.root_path.join("a.txt"),
        harness.proxy.clone(),
        harness.state.clone(),
    );

    let (document, _, _) = generated(&mut harness).await;

    assert!(!document.contains("and more"), "{document}");
    assert!(document.contains("four\nfive\nsix\n"), "{document}");
}

#[tokio::test]
async fn a_generation_of_the_changed_files_can_be_cancelled() {
    let Some((mut harness, _repository)) = project_with_changes() else {
        return;
    };
    ask(&harness, changed("", true));
    outcome(&mut harness).await;

    generate_preview(harness.proxy.clone(), harness.state.clone());
    cancel_generation(harness.proxy.clone(), harness.state.clone());

    let state = harness.wait_for_state(|state| !state.is_generating).await;
    assert_eq!(state.status_message, "Generation cancelled.");
    harness
        .expect_no_event_within(QUIET_PERIOD, "A cancelled generation shows nothing")
        .await;
}

#[tokio::test]
async fn a_document_without_a_repository_fails_with_the_reason() {
    let mut harness = harness_with(&["a.txt"]);
    let lister = HeldLister::default();
    apply_settings(
        changed("", false),
        harness.proxy.clone(),
        harness.state.clone(),
        lister.clone(),
    );
    lister.question(0).await;
    lister.answer(modified(&harness, &["a.txt"]));
    outcome(&mut harness).await;
    if !cfc_test_support::repository::available() {
        return;
    }

    generate_preview(harness.proxy.clone(), harness.state.clone());

    let error = loop {
        match harness.get_next_event().await {
            Some(UserEvent::ShowError(error)) => break error,
            Some(UserEvent::ShowGeneratedContent { .. }) => {
                // The temporary directory lies in a repository of the machine.
                return;
            }
            Some(_) => {}
            None => panic!("Timed out waiting for the outcome of the generation"),
        }
    };
    assert!(error.contains("repository"), "{error}");
    let state = harness.wait_for_state(|state| !state.is_generating).await;
    assert!(!state.is_generating);
}
