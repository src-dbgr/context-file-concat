//! The order of a budget, and what a run makes of one: documents that are counted
//! with the counter of the crate, as a caller counts them.

use super::*;
use crate::token_counter::count_tokens;
use crate::{Concat, ConcatPlan, Concatenation, Format, Header, Report, SkipReason, TreeScope};
use std::fs;
use tempfile::TempDir;

/// The tokens of `text`, as a caller counts them.
fn tokens(text: &str) -> u64 {
    count_tokens(text, &CancellationToken::new()).unwrap() as u64
}

fn write(root: &Path, path: &str, content: impl AsRef<[u8]>) {
    let file = root.join(path);
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(file, content).unwrap();
}

/// Some lines of text that are about `topic`, `lines` of them.
fn text(topic: &str, lines: usize) -> String {
    (0..lines)
        .map(|line| {
            format!("{topic} line {line}: let value_{line} = compute({line}, \"{topic}\");\n")
        })
        .collect()
}

/// A project of sources, manifests, generated files and data, of many sizes and
/// at several depths.
fn project() -> (TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("project");
    write(&root, "README.md", text("readme", 12));
    write(&root, "Cargo.toml", "[package]\nname = \"project\"\n");
    write(&root, "Cargo.lock", text("lock", 40));
    write(&root, "src/main.rs", text("main", 30));
    write(&root, "src/lib.rs", text("lib", 8));
    write(&root, "src/empty.rs", "");
    write(&root, "src/deep/mod.rs", text("deep", 4));
    write(&root, "src/deep/deeper/leaf.rs", text("leaf", 2));
    write(&root, "src/ünïcödé.rs", "// Größe: 日本語 🙂\n");
    write(&root, "data/numbers.csv", text("1,2,3", 25));
    write(&root, "docs/guide.md", text("guide", 60));
    write(&root, "docs/no line end.txt", "the last line has no end");
    write(&root, "web/app.min.js", text("min", 20));
    write(&root, "vendor/lib/code.rs", text("vendored", 3));
    write(&root, "assets/logo.png", [0x89, b'P', b'N', b'G', 0, 1, 2]);
    write(&root, "assets/app.ico", [0, 0, 1, 0, 1, 0, 16, 16]);
    (dir, root)
}

fn concat(root: &Path) -> Concat<'static> {
    Concat::new(root).header(Header::Timestamp("2026-12-05T14:03:11Z".to_string()))
}

fn relative(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .unwrap()
        .to_string_lossy()
        .replace('\\', "/")
}

/// How many files the document has a block for.
fn blocks(report: &Report) -> usize {
    report.files.iter().filter(|file| file.in_document).count()
}

fn embedded(root: &Path, report: &Report) -> Vec<String> {
    report
        .files
        .iter()
        .filter(|file| file.in_document)
        .map(|file| relative(root, &file.path))
        .collect()
}

fn over_budget(root: &Path, report: &Report) -> Vec<String> {
    report
        .files
        .iter()
        .filter(|file| file.skipped == Some(SkipReason::OverBudget))
        .map(|file| relative(root, &file.path))
        .collect()
}

// ---------------------------------------------------------------------------
// The order
// ---------------------------------------------------------------------------

#[test]
fn files_a_tool_has_written_come_last() {
    for path in [
        "Cargo.lock",
        "sub/yarn.lock",
        "package-lock.json",
        "PNPM-LOCK.yaml",
        "go.sum",
        "web/app.min.js",
        "web/app.MIN.CSS",
        "web/app.js.map",
        "web/app.min.mjs",
        "web/styles.css.map",
        "web/app.bundle.js",
        "api/service.pb.go",
        "api/service_pb2.py",
        "lib/model.g.dart",
        "Form1.Designer.cs",
        "tests/__snapshots__/a.txt",
        "tests/cli.snap",
        "data.csv",
        "events.jsonl",
        "run.log",
        "vendor/lib/code.rs",
        "a/node_modules/b/index.js",
        "Third_Party/x.c",
        "dist/bundle.js",
        "src/generated/schema.rs",
    ] {
        assert!(comes_last(Path::new(path)), "{path}");
    }
    for path in [
        "Cargo.toml",
        "src/main.rs",
        "package.json",
        "lock.rs",
        "src/vendor.rs",
        "src/distance/mod.rs",
        "docs/log.md",
        "minjs",
        "",
        // A map somebody drew, and directories whose names say too little.
        "data/world.map",
        "build/gulpfile.js",
        "out/main.rs",
        "target/release.md",
    ] {
        assert!(!comes_last(Path::new(path)), "{path}");
    }
}

#[test]
fn a_readme_and_the_manifests_introduce_a_project() {
    for path in [
        "README",
        "README.md",
        "readme.de.txt",
        "docs/ReadMe.rst",
        "Cargo.toml",
        "package.json",
        "pyproject.toml",
        "go.mod",
        "pom.xml",
        "build.gradle",
        "build.gradle.kts",
        "Gemfile",
        "composer.json",
        "deno.json",
        "mix.exs",
        "src/App/App.csproj",
    ] {
        assert!(introduces_a_project(Path::new(path)), "{path}");
    }
    for path in [
        "readme_generator.py",
        "README-old/notes.txt",
        "package.json.bak",
        "cargo.toml.rs",
        "tsconfig.json",
        "Cargo.lock",
        "",
    ] {
        assert!(!introduces_a_project(Path::new(path)), "{path}");
    }
}

/// Only the level nearest to the root that has such a file is that of the
/// project: the manifests of the packages below it are files like any others.
#[test]
fn what_introduces_the_project_is_on_one_level() {
    let root = Path::new("/p");
    let ordered = |paths: &[&str]| -> Vec<String> {
        let mut files: Vec<PathBuf> = paths.iter().map(|path| root.join(path)).collect();
        files.sort();
        let sizes = vec![Some(100); files.len()];
        order(root, &files, &sizes, |_| false)
            .into_iter()
            .map(|index| relative(root, &files[index]))
            .collect()
    };
    assert_eq!(
        ordered(&[
            ".editorconfig",
            "package.json",
            "README.md",
            "a.ts",
            "packages/a/package.json",
            "packages/a/README.md",
            "packages/a/index.ts",
            "vendor/README.md",
        ]),
        [
            "README.md",
            "package.json",
            ".editorconfig",
            "a.ts",
            "packages/a/README.md",
            "packages/a/index.ts",
            "packages/a/package.json",
            "vendor/README.md",
        ]
    );
    // A project whose manifests lie one level down: that level is the one.
    assert_eq!(
        ordered(&[
            "notes.txt",
            "app/main.py",
            "app/pyproject.toml",
            "app/sub/README.md"
        ]),
        [
            "app/pyproject.toml",
            "notes.txt",
            "app/main.py",
            "app/sub/README.md"
        ]
    );
}

#[test]
fn the_order_is_named_then_written_by_hand_then_shallow_then_small_then_by_path() {
    let root = Path::new("/p");
    let files: Vec<PathBuf> = [
        "/p/Cargo.lock",
        "/p/README.md",
        "/p/a.rs",
        "/p/b.rs",
        "/p/missing.rs",
        "/p/src/deep/x.rs",
        "/p/src/lib.rs",
        "/p/src/named.rs",
        "/p/vendor/v.rs",
    ]
    .iter()
    .map(PathBuf::from)
    .collect();
    let sizes = [
        Some(1),
        Some(500),
        Some(20),
        Some(20),
        None,
        Some(1),
        Some(900),
        Some(10_000),
        Some(1),
    ];
    let ordered = |named: &[&str]| -> Vec<String> {
        order(root, &files, &sizes, |path| {
            named.iter().any(|name| path == root.join(name))
        })
        .into_iter()
        .map(|index| relative(root, &files[index]))
        .collect()
    };
    assert_eq!(
        ordered(&[]),
        [
            // What introduces the project.
            "README.md",
            // Nearest to the root, by size, then by path; a file that is not
            // there after those that are.
            "a.rs",
            "b.rs",
            "missing.rs",
            "src/lib.rs",
            "src/named.rs",
            "src/deep/x.rs",
            // What a tool has written, by the same rules among themselves.
            "Cargo.lock",
            "vendor/v.rs",
        ]
    );
    // What was named comes first, and is ordered by the same rules.
    assert_eq!(
        ordered(&["src/named.rs", "Cargo.lock"])[..3],
        ["src/named.rs", "Cargo.lock", "README.md"]
    );
    // The same files in another order of the selection: the same order.
    let mut reversed = files.clone();
    reversed.reverse();
    let mut reversed_sizes = sizes;
    reversed_sizes.reverse();
    let again: Vec<String> = order(root, &reversed, &reversed_sizes, |_| false)
        .into_iter()
        .map(|index| relative(root, &reversed[index]))
        .collect();
    assert_eq!(again, ordered(&[]));
}

// ---------------------------------------------------------------------------
// What a run makes of a budget
// ---------------------------------------------------------------------------

/// What the header and the tree of a document are, for the tests that go
/// through all of them.
#[derive(Debug, Clone, Copy)]
struct Shape {
    format: Format,
    tree: Option<TreeScope>,
    header: bool,
    /// Whether a binary file gets a block with a marker.
    binary_markers: bool,
}

impl Shape {
    fn all() -> Vec<Shape> {
        let mut shapes = Vec::new();
        for &format in Format::ALL {
            for tree in [None, Some(TreeScope::Project), Some(TreeScope::Selection)] {
                for header in [true, false] {
                    for binary_markers in [false, true] {
                        shapes.push(Shape {
                            format,
                            tree,
                            header,
                            binary_markers,
                        });
                    }
                }
            }
        }
        shapes
    }

    fn of(self, concat: Concat<'static>) -> Concat<'static> {
        let concat = concat
            .format(self.format)
            .tree(self.tree.is_some())
            .binary_markers(self.binary_markers);
        let concat = match self.tree {
            Some(scope) => concat.tree_scope(scope),
            None => concat,
        };
        match self.header {
            true => concat,
            false => concat.header(Header::None),
        }
    }
}

/// The run with `budget`, checked for what holds of every such run: the document
/// is within its budget, its tokens are what the run says they are, the plan said
/// the same, and every file that did not fit would not have fitted beside the
/// files that are in the document.
fn fitted(root: &Path, shape: Shape, budget: u64) -> Concatenation {
    let run = || shape.of(concat(root)).token_budget(budget);
    let plan: ConcatPlan<'_> = run().plan().unwrap();
    let (planned_tokens, planned_size) = (plan.tokens(), plan.estimated_size());
    assert_eq!(plan.token_budget(), Some(budget));
    let expected = plan.expected_files().unwrap();
    let output = plan.run().unwrap();

    let counted = tokens(&output.document);
    assert!(counted <= budget, "{shape:?}: {counted} of {budget} tokens");
    assert_eq!(output.report.tokens, Some(counted), "{shape:?} at {budget}");
    assert_eq!(planned_tokens, Some(counted), "{shape:?} at {budget}");
    assert_eq!(planned_size, output.document.len() as u64);
    assert_eq!(output.report.bytes, output.document.len() as u64);
    assert_eq!(expected, output.report.files, "{shape:?} at {budget}");

    // Another run is the same run.
    let again = run().run().unwrap();
    assert_eq!(again.document, output.document);
    assert_eq!(again.report, output.report);

    // What did not fit does not fit: the document of the files that are in it
    // and of one more is over the budget, whichever that one is.
    let taken: Vec<PathBuf> = output
        .report
        .files
        .iter()
        .filter(|file| file.in_document)
        .map(|file| file.path.clone())
        .collect();
    for file in &output.report.files {
        if file.skipped != Some(SkipReason::OverBudget) {
            continue;
        }
        let with_it = shape
            .of(concat(root))
            .only_files(taken.iter().chain([&file.path]))
            .run()
            .unwrap();
        assert!(
            tokens(&with_it.document) > budget,
            "{shape:?} at {budget}: {} would have fitted",
            file.display_path
        );
    }
    output
}

#[test]
fn a_document_is_within_its_budget_and_holds_what_fits_in_every_format() {
    let (_dir, root) = project();
    for shape in Shape::all() {
        let whole = shape.of(concat(&root)).run().unwrap();
        let all = tokens(&whole.document);
        let files = whole.report.files.len();

        // A budget the whole document fits: the document, to the byte.
        for budget in [all, all + 1, all * 3] {
            let output = fitted(&root, shape, budget);
            assert_eq!(output.document, whole.document, "{shape:?}");
            assert_eq!(over_budget(&root, &output.report), [""; 0]);
        }
        // One token less, and a file is missing.
        let output = fitted(&root, shape, all - 1);
        assert_eq!(
            blocks(&output.report),
            blocks(&whole.report) - 1,
            "{shape:?}"
        );
        assert_eq!(over_budget(&root, &output.report).len(), 1, "{shape:?}");

        // Smaller and smaller budgets, down to one that takes no file.
        let none = shape.of(concat(&root)).only_files([""; 0]).run().unwrap();
        let none = tokens(&none.document);
        let mut seen = std::collections::BTreeSet::new();
        for budget in [
            all * 3 / 4,
            all / 2,
            all / 3,
            all / 5,
            none + 60,
            none + 12,
            none,
        ] {
            if budget < none {
                continue;
            }
            let output = fitted(&root, shape, budget);
            seen.insert(blocks(&output.report));
            assert_eq!(output.report.files.len(), files, "{shape:?}");
        }
        assert!(seen.len() >= 3, "{shape:?}: {seen:?}");
        assert!(seen.contains(&0), "{shape:?}: {seen:?}");
    }
}

/// The token after the budget: with the tokens of the document as the budget the
/// run is the same, and with one token less it takes another selection.
#[test]
fn a_budget_of_the_tokens_of_a_document_gives_that_document() {
    let (_dir, root) = project();
    for shape in Shape::all() {
        let whole = tokens(&shape.of(concat(&root)).run().unwrap().document);
        let first = fitted(&root, shape, whole / 2);
        let used = first.report.tokens.unwrap();
        let same = fitted(&root, shape, used);
        assert_eq!(same.document, first.document, "{shape:?}");
        let less = fitted(&root, shape, used - 1);
        assert_ne!(
            embedded(&root, &less.report),
            embedded(&root, &first.report)
        );
    }
}

#[test]
fn a_file_that_does_not_fit_does_not_keep_the_smaller_ones_out() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("project");
    // By the order, the file nearest to the root is the first to be offered a
    // place.
    write(&root, "large.txt", text("large", 100));
    write(&root, "sub/b.txt", text("b", 3));
    write(&root, "sub/a.txt", text("a", 2));
    for shape in Shape::all() {
        let small = shape
            .of(concat(&root))
            .only_files(["sub/a.txt", "sub/b.txt"])
            .run()
            .unwrap();
        let output = fitted(&root, shape, tokens(&small.document) + 3);
        // The document is in the order of the paths, as every document.
        assert_eq!(embedded(&root, &output.report), ["sub/a.txt", "sub/b.txt"]);
        assert_eq!(over_budget(&root, &output.report), ["large.txt"]);
        if shape.tree != Some(TreeScope::Project) {
            assert_eq!(output.document, small.document, "{shape:?}");
        }
    }
}

#[test]
fn the_files_are_taken_in_the_order_of_the_budget() {
    let (_dir, root) = project();
    let shape = Shape {
        format: Format::Markdown,
        tree: Some(TreeScope::Selection),
        header: true,
        binary_markers: false,
    };
    // Room for one file: the one nearest to the root, and the smallest of those.
    let first = shape
        .of(concat(&root))
        .only_files(["Cargo.toml"])
        .run()
        .unwrap();
    let output = fitted(&root, shape, tokens(&first.document));
    assert_eq!(embedded(&root, &output.report), ["Cargo.toml"]);
    assert_eq!(output.document, first.document);

    // A file that is named comes first, whatever it is; the files of a named
    // directory are ordered like any others.
    let lock = shape
        .of(concat(&root))
        .only_files(["Cargo.lock"])
        .run()
        .unwrap();
    let budget = tokens(&lock.document);
    let output = shape
        .of(concat(&root))
        .only_files(["Cargo.lock", "src"])
        .token_budget(budget)
        .run()
        .unwrap();
    assert_eq!(embedded(&root, &output.report), ["Cargo.lock"]);
    assert_eq!(output.report.tokens, Some(budget));
    assert_eq!(over_budget(&root, &output.report).len(), 6);
    // Not named, the lock file is among the last to be offered a place.
    let output = fitted(&root, shape, budget);
    let taken = embedded(&root, &output.report);
    assert!(!taken.contains(&"Cargo.lock".to_string()), "{taken:?}");
    assert!(taken.contains(&"src/lib.rs".to_string()), "{taken:?}");
}

#[test]
fn a_document_that_does_not_fit_without_a_file_is_refused() {
    let (_dir, root) = project();
    for shape in Shape::all() {
        let none = shape.of(concat(&root)).only_files([""; 0]);
        // (The tree of the project is that of the project, selected or not.)
        let needed = tokens(&none.run().unwrap().document);
        if needed == 0 {
            let output = fitted(&root, shape, 0);
            assert_eq!(output.document, "");
            continue;
        }
        let error = shape
            .of(concat(&root))
            .token_budget(needed - 1)
            .plan()
            .err()
            .unwrap();
        assert_eq!(
            error,
            CoreError::TokenBudgetTooSmall {
                budget: needed - 1,
                needed
            },
            "{shape:?}"
        );
        let output = fitted(&root, shape, needed);
        assert_eq!(blocks(&output.report), 0, "{shape:?}");
    }
    assert_eq!(
        CoreError::TokenBudgetTooSmall {
            budget: 10,
            needed: 250
        }
        .to_string(),
        "The token budget of 10 tokens is too small: the document takes 250 tokens before \
         its first file"
    );
}

/// The files are read when the plan is made, and not again: the document is made
/// of what was read, also where the files have changed since.
#[test]
fn the_files_of_a_document_with_a_budget_are_read_once() {
    let (_dir, root) = project();
    for write_it in [false, true] {
        let whole = concat(&root).format(Format::Xml).run().unwrap();
        let budget = tokens(&whole.document) / 2;
        let expected = concat(&root)
            .format(Format::Xml)
            .token_budget(budget)
            .run()
            .unwrap();
        let plan = concat(&root)
            .format(Format::Xml)
            .token_budget(budget)
            .plan()
            .unwrap();

        let moved = root.with_file_name("moved");
        fs::rename(&root, &moved).unwrap();
        let (document, report) = match write_it {
            true => {
                let mut written = Vec::new();
                let report = plan.write_to(&mut written).unwrap();
                (String::from_utf8(written).unwrap(), report)
            }
            false => {
                let output = plan.run().unwrap();
                (output.document, output.report)
            }
        };
        fs::rename(&moved, &root).unwrap();
        assert_eq!(document, expected.document);
        assert_eq!(report, expected.report);
        assert!(report.embedded().count() > 2);
    }
}

#[test]
fn a_budget_takes_from_what_the_filters_leave() {
    let (_dir, root) = project();
    write(&root, "src/logo.png", [0x89, b'P', b'N', b'G', 0, 1, 2]);
    write(&root, "src/large.rs", text("large", 400));
    let run = || {
        concat(&root)
            .extension("rs")
            .ignore(["vendor/"])
            .max_file_size(4000)
            .tree_scope(TreeScope::Selection)
    };
    let whole = run().run().unwrap();
    let budget = tokens(&whole.document) - 1;
    let output = run().token_budget(budget).run().unwrap();
    assert!(tokens(&output.document) <= budget);
    // The same files are files of the run, and each has one reason at most.
    let paths = |report: &Report| -> Vec<PathBuf> {
        report.files.iter().map(|file| file.path.clone()).collect()
    };
    assert_eq!(paths(&output.report), paths(&whole.report));
    // The last file in the order of the budget: the one furthest from the root.
    assert_eq!(
        over_budget(&root, &output.report),
        ["src/deep/deeper/leaf.rs"]
    );
    let reason = |name: &str| {
        let file = output
            .report
            .files
            .iter()
            .find(|file| relative(&root, &file.path) == name)
            .unwrap();
        file.skipped.as_ref().map(SkipReason::name)
    };
    assert_eq!(reason("src/large.rs"), Some("too_large"));
    assert_eq!(reason("src/lib.rs"), None);

    // A marker is a block like any other: it takes its tokens.
    let run = || {
        concat(&root)
            .binary_markers(true)
            .only_files(["src/logo.png", "src/lib.rs", "src/large.rs"])
            .max_file_size(4000)
            .tree(false)
    };
    let whole = run().run().unwrap();
    let all = tokens(&whole.document);
    let output = run().token_budget(all).run().unwrap();
    assert_eq!(output.document, whole.document);
    assert_eq!(output.report.files, whole.report.files);
    assert_eq!(output.report.tokens, Some(all));
    let output = run().token_budget(all - 1).run().unwrap();
    assert_eq!(
        embedded(&root, &output.report),
        ["src/lib.rs", "src/logo.png"]
    );
    assert_eq!(over_budget(&root, &output.report), ["src/large.rs"]);

    // The limit of the document in bytes is another limit, and holds as well.
    let limited = concat(&root).token_budget(all * 100).max_output_size(64);
    assert_eq!(
        limited.run().unwrap_err(),
        CoreError::OutputTooLarge { limit: 64 }
    );
}

/// Parts that do not lie apart (the path of a block that begins with a space) are
/// counted together: the budget holds, and the count is that of the document.
#[test]
fn a_document_whose_blocks_begin_with_whitespace_is_within_its_budget() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join(" spaced project");
    for (name, lines) in [("a.rs", 3), ("b.rs", 9), ("c.rs", 5), ("sub/d.rs", 1)] {
        write(&root, name, text(name, lines));
    }
    for tree in [false, true] {
        let run = || Concat::new(&root).header(Header::None).tree(tree);
        let whole = tokens(&run().run().unwrap().document);
        for budget in [whole, whole - 1, whole / 2, whole / 4] {
            let output = match run().token_budget(budget).run() {
                Ok(output) => output,
                Err(CoreError::TokenBudgetTooSmall { .. }) if tree => continue,
                Err(error) => panic!("{error}"),
            };
            let counted = tokens(&output.document);
            assert!(counted <= budget, "{counted} of {budget}");
            assert_eq!(output.report.tokens, Some(counted));
            assert_eq!(
                output.report.embedded().count() == 4,
                budget == whole,
                "at {budget} of {whole}"
            );
        }
    }
}

/// Many files: the tree of the selection is not counted for every file, and the
/// result is the one of a tree that is.
#[test]
fn a_selection_of_many_files_is_fitted_with_its_tree() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("many");
    for number in 0..240usize {
        let directory = match number % 4 {
            0 => String::new(),
            1 => format!("mod_{}/", number % 7),
            2 => format!("mod_{}/sub_{}/", number % 7, number % 3),
            _ => format!("z/y/x_{}/", number % 5),
        };
        write(
            &root,
            &format!("{directory}file_{number:03}.rs"),
            text("f", 1 + number % 6),
        );
    }
    for format in [Format::Plain, Format::Xml] {
        let shape = Shape {
            format,
            tree: Some(TreeScope::Selection),
            header: true,
            binary_markers: false,
        };
        let whole = tokens(&shape.of(concat(&root)).run().unwrap().document);
        for budget in [whole - 1, whole / 2, whole / 7] {
            let output = fitted(&root, shape, budget);
            assert!(output.report.embedded().count() > 20);
            // Little is left over: less than any file that did not fit takes.
            assert!(budget - output.report.tokens.unwrap() < 300);
        }
    }
}

#[test]
fn a_run_without_a_budget_counts_nothing() {
    let (_dir, root) = project();
    let plan = concat(&root).plan().unwrap();
    assert_eq!((plan.token_budget(), plan.tokens()), (None, None));
    assert_eq!(plan.run().unwrap().report.tokens, None);
}

#[test]
fn a_run_with_a_budget_can_be_cancelled() {
    let (_dir, root) = project();
    let cancel = CancellationToken::new();
    cancel.cancel();
    let run = concat(&root).token_budget(100_000).cancel_with(cancel);
    assert_eq!(run.run().unwrap_err(), CoreError::Cancelled);
}

/// The header of a document with a budget names the time of its plan: the time
/// takes its part of the budget.
#[test]
fn the_header_of_a_document_with_a_budget_is_counted_with_its_time() {
    let (_dir, root) = project();
    for &format in Format::ALL {
        let output = Concat::new(&root)
            .format(format)
            .token_budget(100_000)
            .run()
            .unwrap();
        assert_eq!(output.report.tokens, Some(tokens(&output.document)));
        assert!(output.document.contains("Z"), "{format}");
    }
}

#[cfg(feature = "serde")]
#[test]
fn the_tokens_and_the_reason_are_part_of_the_serialized_report() {
    let (_dir, root) = project();
    let whole = tokens(&concat(&root).run().unwrap().document);
    let report = concat(&root).token_budget(whole - 1).run().unwrap().report;
    let json = serde_json::to_value(&report).unwrap();
    assert_eq!(json["tokens"], serde_json::json!(report.tokens.unwrap()));
    let left: Vec<&serde_json::Value> = json["files"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|file| file["skipped"]["reason"] == "over_budget")
        .collect();
    assert_eq!(left.len(), 1);
    assert_eq!(left[0]["in_document"], false);
    assert_eq!(serde_json::from_value::<Report>(json).unwrap(), report);
    // A report of a run without a budget has no such field.
    let report = concat(&root).run().unwrap().report;
    assert!(serde_json::to_value(&report)
        .unwrap()
        .get("tokens")
        .is_none());
}

/// A marker can take fewer tokens than the block of an empty file (XML says it
/// in an attribute of an empty element): a file with a marker is taken wherever
/// its block fits, down to the last token.
#[test]
fn a_block_with_a_marker_is_taken_wherever_it_fits() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("win32");
    for name in ["code.ico", "default.ico", "markdown.ico", "sub/yaml.ico"] {
        write(&root, name, [0, 0, 1, 0, 1, 0, 32, 32, 0, 0]);
    }
    write(&root, "empty.txt", "");
    for &format in Format::ALL {
        for tree in [None, Some(TreeScope::Selection)] {
            let shape = Shape {
                format,
                tree,
                header: false,
                binary_markers: true,
            };
            let whole = shape.of(concat(&root)).run().unwrap();
            assert_eq!(blocks(&whole.report), 5);
            let all = tokens(&whole.document);
            let none = shape.of(concat(&root)).only_files([""; 0]).run().unwrap();
            let mut seen = std::collections::BTreeSet::new();
            for budget in tokens(&none.document)..=all {
                // (Every file that is left out would not have fitted: `fitted`.)
                seen.insert(blocks(&fitted(&root, shape, budget).report));
            }
            assert_eq!(seen.into_iter().collect::<Vec<_>>(), [0, 1, 2, 3, 4, 5]);
        }
    }
}

/// The tree of a large selection is counted a few times, not once for every file
/// that does not fit: what is left is known from the tree of the files that
/// were taken, which is counted once for all the files that follow.
#[test]
fn the_tree_of_a_large_selection_is_counted_a_few_times() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("project");
    let mut files = Vec::new();
    for number in 0..400usize {
        let name = format!("m{}/s{}/small_{number:03}.rs", number % 9, number % 4);
        write(&root, &name, text("small", 1 + number % 3));
        files.push(root.join(name));
    }
    let small = files.len();
    // Deeper, so offered a place after the small ones, and each too large for
    // what those leave.
    for number in 0..300usize {
        let name = format!("m{}/s{}/deep/large_{number:03}.rs", number % 9, number % 4);
        write(&root, &name, text("large", 40 + number % 5));
        files.push(root.join(name));
    }
    files.sort();
    let sizes: Vec<Option<u64>> = files
        .iter()
        .map(|file| Some(fs::metadata(file).unwrap().len()))
        .collect();
    let order = order(&root, &files, &sizes, |_| false);
    let never = CancellationToken::new();
    let no_patterns = HashSet::new();
    for &format in Format::ALL {
        let layout = Layout {
            tree: TreeOf::Selection {
                ignore_patterns: &no_patterns,
            },
            ..bare(&root, format)
        };
        // What the small files take, and a few hundred tokens more: room for none
        // of the large ones.
        let of_the_small: Vec<usize> = order
            .iter()
            .copied()
            .filter(|&index| !relative(&root, &files[index]).contains("large"))
            .collect();
        assert_eq!(of_the_small.len(), small);
        let all_small = fit(
            &layout,
            u64::MAX / 2,
            &files,
            &[],
            &of_the_small,
            &never,
            |_| {},
        );
        let budget = all_small.unwrap().tokens + 300;

        let mut reports = Vec::new();
        let fitted = fit(&layout, budget, &files, &[], &order, &never, |fitting| {
            reports.push(fitting)
        })
        .unwrap();
        assert_eq!(fitted.taken.len(), small, "{format}");
        assert_eq!(fitted.over_budget.len(), 300, "{format}");
        assert!(fitted.tree_counts <= 6, "{format}: {}", fitted.tree_counts);
        assert!(fitted.tokens <= budget);
        // The last report is that of the end.
        assert_eq!(
            reports.last(),
            Some(&Fitting {
                offered: 700,
                candidates: 700,
                taken: small
            })
        );
        assert!(reports
            .windows(2)
            .all(|pair| pair[0].offered <= pair[1].offered));
    }
}

/// The last report of a fitting names the files that are taken for good: it is
/// made after the document has been counted, which takes the files that were
/// taken last out again should the document be over its budget.
#[test]
fn the_last_report_of_a_fitting_names_the_files_that_are_in_the_document() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("project");
    let mut files = Vec::new();
    for number in 0..6usize {
        let name = format!("file_{number}.rs");
        write(&root, &name, text(&name, 1 + number));
        files.push(root.join(name));
    }
    let sizes: Vec<Option<u64>> = files
        .iter()
        .map(|file| Some(fs::metadata(file).unwrap().len()))
        .collect();
    let order = order(&root, &files, &sizes, |_| false);
    let never = CancellationToken::new();
    for &format in Format::ALL {
        let layout = bare(&root, format);
        for taken_out_again in [0usize, 2, 6] {
            // (No document of these tests is over its budget when it is counted:
            // the count is told to be, so many times.)
            COUNTS_TAKEN_TO_BE_OVER.set(taken_out_again);
            let mut reports = Vec::new();
            let fitted = fit(&layout, 100_000, &files, &[], &order, &never, |fitting| {
                reports.push(fitting)
            })
            .unwrap();
            assert_eq!(COUNTS_TAKEN_TO_BE_OVER.get(), 0);
            assert_eq!(fitted.taken.len(), 6 - taken_out_again, "{format}");
            assert_eq!(fitted.over_budget.len(), taken_out_again, "{format}");
            // The files that were taken last: the largest ones.
            assert_eq!(fitted.taken, (0..6 - taken_out_again).collect::<Vec<_>>());
            assert_eq!(
                reports.last(),
                Some(&Fitting {
                    offered: 6,
                    candidates: 6,
                    taken: 6 - taken_out_again,
                }),
                "{format}"
            );
        }
    }
}

/// A run with a budget says how far the fitting is, between its scan and its
/// document; a run without one has no such phase.
#[test]
fn the_fitting_is_a_phase_of_the_progress_of_a_run() {
    use crate::Progress;
    let (_dir, root) = project();
    let phases = |budget: Option<u64>| {
        let mut seen: Vec<String> = Vec::new();
        let run = concat(&root).on_progress(|progress| {
            seen.push(match progress {
                Progress::Scanning(_) => "scan".to_string(),
                Progress::Fitting {
                    offered,
                    candidates,
                    taken,
                } => format!("fit {offered}/{candidates}, {taken} taken"),
                Progress::Appended { .. } | Progress::PassedOver { .. } => "file".to_string(),
            });
        });
        let report = match budget {
            Some(budget) => run.token_budget(budget).run().unwrap().report,
            None => run.run().unwrap().report,
        };
        drop(report);
        seen.dedup();
        seen
    };
    let whole = tokens(&concat(&root).run().unwrap().document);
    let with_a_budget = phases(Some(whole - 1));
    let fitting: Vec<&String> = with_a_budget
        .iter()
        .filter(|phase| phase.starts_with("fit"))
        .collect();
    assert_eq!(fitting.last().unwrap().as_str(), "fit 14/14, 13 taken");
    let last_fit = with_a_budget
        .iter()
        .rposition(|phase| phase.starts_with("fit"));
    let first_file = with_a_budget.iter().position(|phase| phase == "file");
    assert!(last_fit < first_file, "{with_a_budget:?}");
    assert!(!phases(None).iter().any(|phase| phase.starts_with("fit")));
}

/// The size of a document with a budget is known before it is generated: one
/// beyond the limit of its size is refused before a byte of it is written.
#[test]
fn a_document_with_a_budget_beyond_its_size_limit_is_refused_before_it_is_written() {
    let (_dir, root) = project();
    let whole = concat(&root).run().unwrap();
    let run = || {
        concat(&root)
            .token_budget(tokens(&whole.document))
            .max_output_size(whole.document.len() as u64 - 1)
    };
    // A plan says what would be; its run fails, and has written nothing.
    let plan = run().plan().unwrap();
    assert_eq!(plan.estimated_size(), whole.document.len() as u64);
    let mut written = Vec::new();
    assert_eq!(
        plan.write_to(&mut written).unwrap_err(),
        CoreError::OutputTooLarge {
            limit: whole.document.len() as u64 - 1
        }
    );
    assert_eq!(written, b"");
    // Without a budget the same run has written the beginning of its document.
    let mut written = Vec::new();
    let unbudgeted = concat(&root).max_output_size(whole.document.len() as u64 - 1);
    assert!(unbudgeted.write_to(&mut written).is_err());
    assert!(!written.is_empty());
    // With room for it, it is written.
    let mut written = Vec::new();
    let roomy = concat(&root)
        .token_budget(tokens(&whole.document))
        .max_output_size(whole.document.len() as u64);
    roomy.write_to(&mut written).unwrap();
    assert_eq!(written, whole.document.as_bytes());
}

// ---------------------------------------------------------------------------
// What is not read
// ---------------------------------------------------------------------------

/// What the rule about the size of a file rests on: the block of a file that is
/// text holds at least the bytes of the file, in every format, whatever the
/// decoding and the escaping make of them.
#[test]
fn the_block_of_a_text_file_holds_at_least_its_bytes() {
    use crate::file_handler::decode_text;
    let contents: [&[u8]; 9] = [
        b"plain text\nof two lines\n",
        b"no line end",
        b"",
        // A legacy encoding, and UTF-8 with damaged places.
        b"K\xf6nnen und m\xfcssen, \x80 100\n",
        b"gr\xc3\xb6\xc3\x9fer \xe2\x82 kaputt \xf0\x9f\x98 und \xc3\n",
        // What a format has to escape or to replace.
        b"a ]]> b ]]]]>> c\n```\n````rust\n",
        b"control \x01\x02\x1b\x7f characters\r\nand a form feed \x0c\n",
        "\u{fffe} and \u{ffff}, \u{85}, \u{2028}, \u{1f600}\n".as_bytes(),
        b"<|endoftext|><file path=\"x\">&amp;</file>\n",
    ];
    for content in contents {
        let text = decode_text(Path::new("a.txt"), content.to_vec()).expect("text");
        assert!(text.len() >= content.len(), "{content:?}");
        let body = Body {
            text,
            skipped: None,
        };
        for &format in Format::ALL {
            let block = block(format.renderer(), "project/a.txt", &body);
            assert!(block.len() >= content.len(), "{format}: {content:?}");
            assert!(
                tokens(&block) >= fewest_tokens_of(content.len() as u64),
                "{format}: {content:?}"
            );
        }
    }
}

/// A document without a header and a tree, for the tests that fit files
/// themselves.
fn bare(root: &Path, format: Format) -> Layout<'_> {
    Layout {
        root,
        relative_paths: true,
        format,
        generated_at: None,
        tree: TreeOf::Nothing,
        changes: None,
        max_file_size: crate::DEFAULT_MAX_FILE_SIZE,
    }
}

/// A file that cannot be opened shows whether somebody tried: opened, it gets a
/// marker, which fits; not opened, it is text of a size that does not.
#[cfg(unix)]
#[test]
fn a_text_file_whose_size_tells_that_it_does_not_fit_is_not_opened() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("project");
    write(&root, "large.txt", text("large", 600));
    write(&root, "small.txt", "small\n");
    let large = root.join("large.txt");
    fs::set_permissions(&large, fs::Permissions::from_mode(0o000)).unwrap();
    // (Whoever may read everything, as root in a container, reads this file too.)
    let cannot_be_opened = fs::read(&large).is_err();
    let files = [large.clone(), root.join("small.txt")];
    let never = CancellationToken::new();
    let size = fs::metadata(&large).unwrap().len();
    let budget = 200;
    assert!(fewest_tokens_of(size) > budget);

    for &format in Format::ALL {
        let layout = bare(&root, format);
        // Listed as text by the scan: the size says that it does not fit.
        let fitted = fit(
            &layout,
            budget,
            &files,
            &[true, true],
            &[0, 1],
            &never,
            |_| {},
        )
        .unwrap();
        assert_eq!((fitted.taken, fitted.over_budget), (vec![1], vec![0]));
        assert_eq!(fitted.unread, 1, "{format}");
        // Not known to be text: it is opened, to see what the document holds for
        // it.
        let fitted = fit(
            &layout,
            budget,
            &files,
            &[false, true],
            &[0, 1],
            &never,
            |_| {},
        )
        .unwrap();
        assert_eq!(fitted.unread, 0, "{format}");
        if cannot_be_opened {
            assert_eq!(fitted.taken, [0, 1], "{format}");
            let marker = fitted.bodies[0].as_ref().unwrap();
            assert!(matches!(
                marker.skipped,
                Some(SkipReason::Unreadable { .. })
            ));
        }
    }
    fs::set_permissions(&large, fs::Permissions::from_mode(0o644)).unwrap();
}

/// Of a project of large files and a small budget, few files are read, and the
/// run takes what it would take if it read them all.
#[test]
fn large_files_are_not_read_for_a_small_budget_and_the_result_is_the_same() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("project");
    let mut files = Vec::new();
    for number in 0..40 {
        let name = format!("src/large_{number:02}.rs");
        write(&root, &name, text("large", 1200 + number));
        files.push(root.join(name));
    }
    for (name, lines) in [("a.rs", 1), ("b.rs", 2), ("src/c.rs", 3)] {
        write(&root, name, text(name, lines));
        files.push(root.join(name));
    }
    files.sort();
    let sizes: Vec<Option<u64>> = files
        .iter()
        .map(|file| Some(fs::metadata(file).unwrap().len()))
        .collect();
    let order = order(&root, &files, &sizes, |_| false);
    let never = CancellationToken::new();
    let budget = 300;
    for &format in Format::ALL {
        let layout = bare(&root, format);
        let all_text = vec![true; files.len()];
        let fitted = fit(&layout, budget, &files, &all_text, &order, &never, |_| {}).unwrap();
        assert_eq!(fitted.unread, 40, "{format}");
        // Read one by one, the same files are taken, and the count is the same.
        let read = fit(&layout, budget, &files, &[], &order, &never, |_| {}).unwrap();
        assert_eq!(read.unread, 0, "{format}");
        assert_eq!(fitted.taken, read.taken, "{format}");
        assert_eq!(fitted.over_budget, read.over_budget, "{format}");
        assert_eq!(fitted.tokens, read.tokens, "{format}");
        assert_eq!(fitted.taken.len(), 3, "{format}");
    }
    // And through the facade, which knows from its scan what is text.
    let shape = Shape {
        format: Format::Markdown,
        tree: Some(TreeScope::Selection),
        header: true,
        binary_markers: false,
    };
    let small = shape
        .of(concat(&root))
        .only_files(["a.rs", "b.rs", "src/c.rs"])
        .run()
        .unwrap();
    let output = fitted(&root, shape, tokens(&small.document) + 100);
    assert_eq!(output.document, small.document);
    assert_eq!(over_budget(&root, &output.report).len(), 40);
}

// ---------------------------------------------------------------------------
// With the changed files
// ---------------------------------------------------------------------------

#[cfg(feature = "git")]
mod changed {
    use super::*;
    use crate::ChangedFiles;
    use cfc_test_support::repository::Repository;

    fn repository() -> Option<(TempDir, Repository)> {
        let dir = tempfile::tempdir().unwrap();
        let repository = Repository::init(&dir.path().join("project"))?;
        repository.write("a.rs", text("a", 4));
        repository.write("src/b.rs", text("b", 30));
        repository.write("src/c.rs", text("c", 6));
        repository.write("gone.rs", text("gone", 3));
        repository.write("same.rs", text("same", 50));
        repository.commit_all("first");
        repository.write("a.rs", text("a changed", 5));
        repository.write("src/b.rs", text("b changed", 31));
        repository.write("src/c.rs", text("c changed", 6));
        repository.write("new.rs", text("new", 2));
        fs::remove_file(repository.root().join("gone.rs")).unwrap();
        Some((dir, repository))
    }

    #[test]
    fn the_changes_and_their_diff_are_whole_and_the_files_fit_beside_them() {
        let Some((_dir, repository)) = repository() else {
            return;
        };
        let root = repository.root();
        for &format in Format::ALL {
            for diff in [false, true] {
                let run = || {
                    concat(root)
                        .format(format)
                        .tree_scope(TreeScope::Selection)
                        .changed(ChangedFiles::in_working_tree().with_diff(diff))
                };
                let whole = run().run().unwrap();
                let all = tokens(&whole.document);
                assert_eq!(embedded(root, &whole.report).len(), 4);

                let same = run().token_budget(all).run().unwrap();
                assert_eq!(same.document, whole.document, "{format}, diff: {diff}");
                assert_eq!(same.report.tokens, Some(all));

                let output = run().token_budget(all - 1).run().unwrap();
                let counted = tokens(&output.document);
                assert!(counted < all);
                assert_eq!(output.report.tokens, Some(counted));
                assert_eq!(over_budget(root, &output.report), ["src/b.rs"]);
                // The file that did not fit is a change of the run: listed, with
                // what became of it, and with its part of the diff.
                let left = output
                    .report
                    .files
                    .iter()
                    .find(|file| file.skipped == Some(SkipReason::OverBudget))
                    .unwrap();
                assert!(left.change.is_some());
                // Under the path a document shows for it, which is written with
                // the separator of the platform.
                assert!(left.display_path.ends_with("b.rs"));
                assert!(output.document.contains(&left.display_path));
                assert_eq!(output.document.contains("b changed line 30"), diff);
                assert_eq!(output.document.contains("-gone line 0"), diff);
                let plan = run().token_budget(all - 1).plan().unwrap();
                assert_eq!(plan.tokens(), Some(counted));
                assert_eq!(plan.changes().unwrap().lines.len(), 5);
                assert_eq!(plan.changes().unwrap().diff.is_some(), diff);

                // The changes alone, and nothing less than them.
                let Err(CoreError::TokenBudgetTooSmall { needed, .. }) =
                    run().token_budget(0).run()
                else {
                    panic!("{format}, diff: {diff}: a document of no token");
                };
                let output = run().token_budget(needed).run().unwrap();
                assert_eq!(output.report.embedded().count(), 0);
                assert_eq!(tokens(&output.document), needed);
                assert_eq!(over_budget(root, &output.report).len(), 4);
                assert_eq!(output.document.contains("+b changed line 30"), diff);
                assert_eq!(
                    run().token_budget(needed - 1).run().unwrap_err(),
                    CoreError::TokenBudgetTooSmall {
                        budget: needed - 1,
                        needed
                    }
                );
            }
        }
    }
}
