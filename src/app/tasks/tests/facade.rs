//! A generation that is a run of the facade of the core: a document within a budget
//! of tokens (and the plumbing it shares with a document of the changed files, whose
//! tests against a repository are in `app/changed_files/tests.rs`).

use super::*;
use crate::app::changed_files::{ChangedFilesAnswer, ChangedFilesSettings};
use crate::app::events::{GenerationSummary, OverBudgetFile};
use crate::app::state::StatusNotice;
use cfc_core::ChangeKind;

/// A runner that answers what the test tells it to, once it is told to go on.
struct MockRunner {
    outcome: Result<RunOutput, CoreError>,
    /// Sends the run it was asked for.
    asked: Option<oneshot::Sender<FacadeRun>>,
    /// The run waits for this, if there is one.
    go_on: Option<oneshot::Receiver<()>>,
}

impl MockRunner {
    fn answering(outcome: Result<RunOutput, CoreError>) -> Self {
        Self {
            outcome,
            asked: None,
            go_on: None,
        }
    }
}

impl DocumentRunner for Mutex<MockRunner> {
    async fn run(&self, run: FacadeRun) -> Result<RunOutput, CoreError> {
        let (asked, go_on, outcome) = {
            let mut runner = self.lock().unwrap();
            (
                runner.asked.take(),
                runner.go_on.take(),
                runner.outcome.clone(),
            )
        };
        if let Some(asked) = asked {
            let _ = asked.send(run);
        }
        if let Some(go_on) = go_on {
            let _ = go_on.await;
        }
        outcome
    }
}

fn summary(embedded_files: usize, over_budget: &[&str]) -> GenerationSummary {
    GenerationSummary {
        token_budget: 1000,
        embedded_files,
        over_budget_files: over_budget.len(),
        over_budget_bytes: 10 * over_budget.len() as u64,
        over_budget: over_budget
            .iter()
            .map(|path| OverBudgetFile {
                path: path.to_string(),
                size: Some(10),
            })
            .collect(),
    }
}

/// A harness with `files` listed and selected, and a budget of tokens.
fn harness_with_budget(files: &[&str], budget: u64) -> TestHarness {
    let harness = TestHarness::new();
    for file in files {
        harness.create_file(file, &format!("the content of {file}\n"));
    }
    harness.set_initial_files(files);
    {
        let mut state = harness.state.lock();
        for file in files {
            let path = harness.root_path.join(file);
            state.selected_files.insert(path);
        }
        state.config_mut().token_budget = Some(budget);
    }
    harness
}

#[test]
fn a_generation_of_nothing_but_the_selection_is_no_run_of_the_facade() {
    let harness = TestHarness::new();
    harness.set_initial_files(&["a.txt"]);
    assert_eq!(FacadeRun::of(&harness.state.lock()), None);

    // The settings of the changed files while the switch is off change nothing.
    harness
        .state
        .lock()
        .set_changed_files_settings(ChangedFilesSettings {
            enabled: false,
            since: "main".to_string(),
            include_diff: true,
        });
    assert_eq!(FacadeRun::of(&harness.state.lock()), None);
}

#[test]
fn the_run_takes_over_what_the_application_has_decided() {
    let harness = harness_with_budget(&["b.txt", "a.txt", "sub/c.txt"], 5000);
    {
        let mut state = harness.state.lock();
        let config = state.config_mut();
        config.ignore_patterns = HashSet::from(["*.log".to_string()]);
        config.tree_ignore_patterns = HashSet::from(["docs".to_string()]);
        config.include_tree_by_default = false;
        config.use_relative_paths = false;
        config.max_file_size_mb = 3;
        let unselected = harness.root_path.join("b.txt");
        state.selected_files.remove(&unselected);
    }

    let run = FacadeRun::of(&harness.state.lock()).expect("a budget is a run of the facade");

    assert_eq!(run.root, harness.root_path);
    assert_eq!(
        run.files,
        [
            harness.root_path.join("a.txt"),
            harness.root_path.join("sub/c.txt")
        ],
        "the selected files, in the order of the tree"
    );
    assert_eq!(run.ignore_patterns, HashSet::from(["*.log".to_string()]));
    assert_eq!(
        run.tree_ignore_patterns,
        HashSet::from(["docs".to_string()])
    );
    assert!(!run.include_tree && !run.use_relative_paths);
    assert_eq!(run.max_file_size, 3 * 1024 * 1024);
    assert_eq!((run.token_budget, &run.changes), (Some(5000), &None));
    assert!(run.estimated_size > 0);
}

/// A file that is gone has no row to select: a document of the changed files names
/// it all the same.
#[test]
fn a_run_over_the_changed_files_names_the_files_that_are_gone() {
    let harness = TestHarness::new();
    harness.create_file("a.txt", "text\n");
    harness.set_initial_files(&["a.txt"]);
    let (a, gone) = (
        harness.root_path.join("a.txt"),
        harness.root_path.join("gone.txt"),
    );
    {
        let mut state = harness.state.lock();
        state.set_changed_files_settings(ChangedFilesSettings {
            enabled: true,
            since: "main".to_string(),
            include_diff: true,
        });
        let question = state.begin_changed_files_query();
        let answer = ChangedFilesAnswer::for_test(&[
            (&a, ChangeKind::Modified, None),
            (&gone, ChangeKind::Deleted, None),
        ]);
        assert!(state.finish_changed_files_query(&question, Ok(Arc::new(answer))));
        state.selected_files.insert(a.clone());
    }

    let run = FacadeRun::of(&harness.state.lock()).expect("the changed files are a run");

    assert_eq!(run.files, [a, gone]);
    let changes = run.changes.expect("a run over the changed files");
    assert_eq!(
        (changes.since.as_deref(), changes.diff),
        (Some("main"), true)
    );
    assert_eq!(run.token_budget, None);
}

#[tokio::test]
async fn a_document_within_a_budget_is_shown_with_what_was_left_out() {
    let mut harness = harness_with_budget(&["a.txt", "b.txt", "c.txt"], 1000);
    let run = FacadeRun::of(&harness.state.lock()).unwrap();
    let runner = MockRunner::answering(Ok(RunOutput {
        document: "the document".to_string(),
        tokens: Some(987),
        summary: Some(summary(1, &["p/b.txt", "p/c.txt"])),
    }));
    let token = harness.state.lock().begin_generation();

    facade_generation_task(
        harness.proxy.clone(),
        harness.state.clone(),
        Mutex::new(runner),
        // The tokens are those the run has counted: nothing is counted again.
        MockTokenizer { token_count: 1 },
        token,
        run,
    )
    .await;

    let events = harness.drain_events();
    assert_eq!(events.len(), 2, "{events:?}");
    let UserEvent::ShowGeneratedContent {
        document,
        token_count,
        summary: shown,
    } = &events[0]
    else {
        panic!("Expected the generated content, got {:?}", events[0]);
    };
    assert_eq!(document.text(), "the document");
    assert_eq!(*token_count, 987);
    assert_eq!(shown.as_ref(), Some(&summary(1, &["p/b.txt", "p/c.txt"])));
    let UserEvent::StateUpdate(state) = &events[1] else {
        panic!("Expected a state update, got {:?}", events[1]);
    };
    assert!(!state.is_generating);
    assert_eq!(
        state.status_message,
        "Token budget 1k: 2 of 3 selected files left out."
    );
    assert_eq!(
        harness.state.lock().generated_document(document.id()),
        Some(document.clone())
    );
}

/// A run without a budget has counted nothing: its document is counted here.
#[tokio::test]
async fn a_document_the_run_has_not_counted_is_counted() {
    let mut harness = harness_with_budget(&["a.txt"], 1000);
    let run = FacadeRun::of(&harness.state.lock()).unwrap();
    harness.state.lock().status = StatusNotice::Ready;
    let runner = MockRunner::answering(Ok(RunOutput {
        document: "the document".to_string(),
        tokens: None,
        summary: None,
    }));
    let token = harness.state.lock().begin_generation();

    facade_generation_task(
        harness.proxy.clone(),
        harness.state.clone(),
        Mutex::new(runner),
        MockTokenizer { token_count: 3 },
        token,
        run,
    )
    .await;

    let events = harness.drain_events();
    assert!(
        matches!(
            &events[0],
            UserEvent::ShowGeneratedContent {
                token_count: 3,
                summary: None,
                ..
            }
        ),
        "{events:?}"
    );
    assert_eq!(harness.state.lock().status, StatusNotice::Ready);
}

#[tokio::test]
async fn a_budget_the_document_does_not_fit_is_said_with_what_to_do() {
    let mut harness = harness_with_budget(&["a.txt"], 5);
    let run = FacadeRun::of(&harness.state.lock()).unwrap();
    let runner = MockRunner::answering(Err(CoreError::TokenBudgetTooSmall {
        budget: 5,
        needed: 40,
    }));
    let token = harness.state.lock().begin_generation();

    facade_generation_task(
        harness.proxy.clone(),
        harness.state.clone(),
        Mutex::new(runner),
        MockTokenizer { token_count: 0 },
        token,
        run,
    )
    .await;

    let events = harness.drain_events();
    let UserEvent::ShowError(message) = &events[0] else {
        panic!("Expected an error, got {:?}", events[0]);
    };
    assert_eq!(
        message,
        "The token budget of 5 tokens is too small: the document takes 40 tokens before its \
         first file. Raise the budget or leave out the directory tree."
    );
    assert!(!harness.state.lock().is_generating());
}

/// The cancel path of a run that could not be aborted in time: cancelling releases
/// the generating state, and the run that ends afterwards publishes nothing.
#[tokio::test]
async fn a_cancelled_run_of_the_facade_ends_silently() {
    let mut harness = harness_with_budget(&["a.txt"], 1000);
    let run = FacadeRun::of(&harness.state.lock()).unwrap();
    let (asked, was_asked) = oneshot::channel();
    let (go_on, wait) = oneshot::channel();
    let runner = MockRunner {
        outcome: Err(CoreError::Cancelled),
        asked: Some(asked),
        go_on: Some(wait),
    };
    let token = harness.state.lock().begin_generation();

    let task = tokio::spawn(facade_generation_task(
        harness.proxy.clone(),
        harness.state.clone(),
        Mutex::new(runner),
        MockTokenizer { token_count: 0 },
        token.clone(),
        run.clone(),
    ));
    assert_eq!(was_asked.await.unwrap(), run);

    harness.state.lock().cancel_current_generation();
    assert!(token.is_cancelled());
    let _ = go_on.send(());
    let _ = task.await;

    harness.assert_no_events("A cancelled generation must not publish an outcome");
    assert!(!harness.state.lock().is_generating());
}

// --- The run of the core ------------------------------------------------------------

/// The real thing: the files that fit are in the document, the others are named, and
/// the tokens are those of the document.
#[tokio::test]
async fn the_core_fits_the_selection_into_the_budget() {
    let harness = TestHarness::new();
    harness.create_file("small.txt", "a few words\n");
    harness.create_file("large.txt", &"many words of a large file\n".repeat(400));
    harness.set_initial_files(&["large.txt", "small.txt"]);
    {
        let mut state = harness.state.lock();
        for file in ["large.txt", "small.txt"] {
            let path = harness.root_path.join(file);
            state.selected_files.insert(path);
        }
        state.config_mut().token_budget = Some(200);
    }
    let run = FacadeRun::of(&harness.state.lock()).unwrap();
    let cancellation = CancellationToken::new();
    let runner = RealDocumentRunner {
        cancellation: cancellation.clone(),
        max_output_size: MAX_OUTPUT_SIZE,
    };

    let output = runner.run(run.clone()).await.expect("the run succeeds");

    assert!(output.document.contains("a few words"));
    assert!(!output.document.contains("many words"));
    let tokens = output.tokens.expect("a run with a budget counts");
    assert!(tokens <= 200, "{tokens} tokens");
    assert_eq!(
        Some(tokens as usize),
        token_counter::count_tokens(&output.document, &cancellation)
    );
    let summary = output.summary.expect("a run with a budget has a summary");
    assert_eq!(
        (
            summary.token_budget,
            summary.embedded_files,
            summary.over_budget_files
        ),
        (200, 1, 1)
    );
    assert_eq!(summary.over_budget.len(), 1);
    assert!(
        summary.over_budget[0].path.ends_with("large.txt"),
        "{summary:?}"
    );
    assert_eq!(summary.over_budget_bytes, 27 * 400);
    // The tree of such a document is that of what it embeds.
    assert!(
        !output.document.contains("large.txt"),
        "{}",
        output.document
    );

    // A budget not even the frame of the document fits.
    let too_small = FacadeRun {
        token_budget: Some(1),
        ..run
    };
    let error = runner.run(too_small).await.unwrap_err();
    assert!(
        matches!(error, CoreError::TokenBudgetTooSmall { budget: 1, .. }),
        "{error:?}"
    );
}

/// The one thing such a document says otherwise than a document of the selection
/// as it is: its tree is that of the files it embeds, not that of the project
/// (a tree of everything would take the budget before the first file, and the
/// other front ends of the core draw it the same way). The blocks are the same.
#[tokio::test]
async fn the_tree_of_a_document_within_a_budget_is_that_of_its_files() {
    let harness = TestHarness::new();
    harness.create_file("chosen.txt", "the chosen content\n");
    harness.create_file("other.txt", "the other content\n");
    harness.set_initial_files(&["chosen.txt", "other.txt"]);
    let chosen = harness.root_path.join("chosen.txt");
    harness.state.lock().selected_files.insert(chosen);
    assert!(harness.state.lock().config().include_tree_by_default);
    let cancellation = CancellationToken::new();

    // The document of the selection, as every generation without the two options.
    let plan = harness.plan();
    let tree = plan.tree.expect("the document has a tree");
    let of_the_selection = RealContentGenerator {
        cancellation: cancellation.clone(),
        max_file_size: DEFAULT_MAX_FILE_SIZE,
        max_output_size: MAX_OUTPUT_SIZE,
        expected_output_size: plan.estimated_size,
    }
    .generate(
        &plan.selected_files,
        &plan.root,
        true,
        tree.items,
        tree.ignore_patterns,
        plan.use_relative_paths,
    )
    .await
    .unwrap();

    // The same selection within a budget everything fits.
    harness.state.lock().config_mut().token_budget = Some(100_000);
    let run = FacadeRun::of(&harness.state.lock()).unwrap();
    let within_a_budget = RealDocumentRunner {
        cancellation,
        max_output_size: MAX_OUTPUT_SIZE,
    }
    .run(run)
    .await
    .unwrap()
    .document;

    for document in [&of_the_selection, &within_a_budget] {
        assert!(document.contains("chosen.txt"), "{document}");
        assert!(document.contains("the chosen content\n"), "{document}");
        assert!(!document.contains("the other content"), "{document}");
    }
    // The file that is not selected: in the tree of the project, not in the other.
    assert!(of_the_selection.contains("other.txt"), "{of_the_selection}");
    assert!(!within_a_budget.contains("other.txt"), "{within_a_budget}");
    // Apart from the time of the header and the tree, the two are one document.
    let blocks = |document: &str| {
        let start = document.find("chosen.txt\n===FILE-START===");
        document[start.expect("the block of the file")..].to_string()
    };
    assert_eq!(blocks(&of_the_selection), blocks(&within_a_budget));
}
