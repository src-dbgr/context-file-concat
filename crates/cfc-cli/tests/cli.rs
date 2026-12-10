//! The binary `cfc` as its callers meet it: a process with arguments, two streams
//! and an exit code.
//!
//! Every test runs the binary on a project in a temporary directory. What the
//! document has to look like is not tested here (that is the core's to say, and
//! tested there): a document of the tool is compared with the document the facade
//! of the core returns for the same options.

use cfc_core::token_counter::count_tokens;
use cfc_core::{CancellationToken, Concat, Format, Header, TreeScope};
use cfc_test_support::repository::{at_home, at_no_home};
use serde_json::{json, Value};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use tempfile::TempDir;

/// The time every header of these tests names.
const THEN: &str = "2026-01-02 03:04:05";

/// A project named `project`:
///
/// ```text
/// project/
/// ├── docs/guide.md         "# Guide\nSee Main.\n"
/// ├── src/lib.rs            "pub fn lib() {}\n"
/// ├── src/main.rs           "fn main() { lib(); }\n"
/// ├── target/out.log        (ignored by .gitignore)
/// ├── .gitignore            "target/\n"
/// ├── logo.png              (binary)
/// └── notes.txt             "main points\n"
/// ```
fn project() -> (TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("project");
    for directory in ["docs", "src", "target"] {
        fs::create_dir_all(root.join(directory)).unwrap();
    }
    fs::write(root.join("docs/guide.md"), "# Guide\nSee Main.\n").unwrap();
    fs::write(root.join("src/lib.rs"), "pub fn lib() {}\n").unwrap();
    fs::write(root.join("src/main.rs"), "fn main() { lib(); }\n").unwrap();
    fs::write(root.join("target/out.log"), "built\n").unwrap();
    fs::write(root.join(".gitignore"), "target/\n").unwrap();
    fs::write(root.join("logo.png"), [0x89, b'P', b'N', b'G', 0, 1, 2]).unwrap();
    fs::write(root.join("notes.txt"), "main points\n").unwrap();
    (dir, root)
}

/// What a run of the binary left behind.
struct Run {
    code: Option<i32>,
    stdout: Vec<u8>,
    stderr: String,
}

impl Run {
    fn stdout(&self) -> &str {
        std::str::from_utf8(&self.stdout).unwrap()
    }

    /// Standard output as the one JSON object it is to be: one line, nothing else.
    fn json(&self) -> Value {
        let stdout = self.stdout();
        assert!(stdout.ends_with('\n'), "ends with a line feed: {stdout:?}");
        assert_eq!(stdout.trim_end().lines().count(), 1, "one line: {stdout:?}");
        let value: Value = serde_json::from_str(stdout).unwrap();
        assert_eq!(value["schema_version"], 1, "{stdout}");
        value
    }

    /// The error a failed run with `--json` reports; standard error stays empty.
    fn json_error(&self, code: i32, kind: &str) -> Value {
        assert_eq!(self.code, Some(code), "{}{}", self.stdout(), self.stderr);
        let value = self.json();
        assert_eq!(value["error"]["kind"], kind, "{value}");
        assert!(value["error"]["message"]
            .as_str()
            .is_some_and(|m| !m.is_empty()));
        assert!(value["error"].get("path").is_some(), "{value}");
        assert_eq!(self.stderr, "");
        value["error"].clone()
    }

    #[track_caller]
    fn succeeded(&self) -> &Self {
        assert_eq!(self.code, Some(0), "{}{}", self.stdout(), self.stderr);
        self
    }
}

fn cfc<I, S>(arguments: I) -> Run
where
    I: IntoIterator<Item = S>,
    S: AsRef<std::ffi::OsStr>,
{
    cfc_with_input(arguments, b"")
}

fn cfc_with_input<I, S>(arguments: I, input: &[u8]) -> Run
where
    I: IntoIterator<Item = S>,
    S: AsRef<std::ffi::OsStr>,
{
    // What `cfc` reads of a home directory, and what the git it asks reads there,
    // is the same on every machine: nothing.
    let mut child = at_no_home(env!("CARGO_BIN_EXE_cfc"))
        .args(arguments)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // The inputs of these tests fit into the buffer of a pipe.
    let mut stdin = child.stdin.take().unwrap();
    stdin.write_all(input).unwrap();
    drop(stdin);
    let output = child.wait_with_output().unwrap();
    Run {
        code: output.status.code(),
        stdout: output.stdout,
        stderr: String::from_utf8(output.stderr).unwrap(),
    }
}

/// The arguments of a run over `root` with the header of these tests.
fn at(root: &Path, more: &[&str]) -> Vec<std::ffi::OsString> {
    let mut arguments = vec![root.as_os_str().to_owned()];
    arguments.extend(["--timestamp", THEN].map(Into::into));
    arguments.extend(more.iter().map(Into::into));
    arguments
}

/// The run of the facade the tool is compared with.
fn facade(root: &Path) -> Concat<'static> {
    Concat::new(root).header(Header::Timestamp(THEN.to_string()))
}

/// The names of the entries of a directory.
fn names_in(directory: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(directory)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

/// The files of a JSON result, as `src/main.rs`, that fulfil `wanted`.
fn files_where(root: &Path, result: &Value, wanted: impl Fn(&Value) -> bool) -> Vec<String> {
    result["files"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|file| wanted(file))
        .map(|file| {
            let path = Path::new(file["path"].as_str().unwrap());
            let below = path.strip_prefix(root).unwrap();
            below.to_string_lossy().replace('\\', "/")
        })
        .collect()
}

/// The files whose content is in the document of a JSON result.
fn embedded(root: &Path, result: &Value) -> Vec<String> {
    files_where(root, result, |file| {
        file["in_document"] == true && file["skipped"].is_null()
    })
}

/// A JSON result as it is the same on every machine: the temporary directory is
/// `[TMP]`, and paths are written with `/`.
fn portable(result: &Value, temporary: &Path) -> String {
    fn walk(value: &mut Value, temporary: &str) {
        match value {
            Value::String(text) if text.contains(temporary) => {
                *text = text.replace(temporary, "[TMP]").replace('\\', "/");
            }
            Value::Array(values) => values.iter_mut().for_each(|value| walk(value, temporary)),
            Value::Object(fields) => {
                for (name, value) in fields.iter_mut() {
                    if name == "display_path" {
                        if let Value::String(text) = value {
                            *text = text.replace('\\', "/");
                        }
                    }
                    walk(value, temporary);
                }
            }
            _ => {}
        }
    }
    let mut result = result.clone();
    walk(&mut result, temporary.to_str().unwrap());
    serde_json::to_string_pretty(&result).unwrap()
}

// --- concat: the document ---------------------------------------------------

#[test]
fn the_document_on_standard_output_is_that_of_the_facade_in_every_format() {
    let (_dir, root) = project();
    for format in Format::ALL {
        let expected = facade(&root).format(*format).run().unwrap();

        let run = cfc(at(&root, &["--format", format.name()]));
        run.succeeded();
        assert_eq!(run.stdout(), expected.document, "{format}");
        // The summary is for the person, on the other stream.
        assert!(
            run.stderr.starts_with("cfc: 5 files embedded, 1 skipped, "),
            "{}",
            run.stderr
        );
        assert!(run
            .stderr
            .contains(&format!("{} bytes", expected.report.bytes)));
    }
    // `concat` by name, and `-o -`, are the same run.
    let plain = facade(&root).run().unwrap().document;
    let mut by_name = vec!["concat".into()];
    by_name.extend(at(&root, &["-o", "-", "-q"]));
    let run = cfc(by_name);
    run.succeeded();
    assert_eq!(run.stdout(), plain);
    assert_eq!(run.stderr, "", "--quiet");
}

#[test]
fn a_document_goes_to_a_file_and_standard_output_stays_empty() {
    let (dir, root) = project();
    let output = dir.path().join("out.md");

    let run = cfc(at(
        &root,
        &["-f", "markdown", "-o", output.to_str().unwrap(), "--tokens"],
    ));
    run.succeeded();

    let expected = facade(&root)
        .format(Format::Markdown)
        .run()
        .unwrap()
        .document;
    let written = fs::read_to_string(&output).unwrap();
    assert_eq!(written, expected);
    assert_eq!(run.stdout(), "");
    let tokens = count_tokens(&written, &CancellationToken::new()).unwrap();
    assert!(
        run.stderr
            .contains(&format!(", {tokens} tokens (cl100k_base), written to ")),
        "{}",
        run.stderr
    );
    // Nothing but the document is left beside it.
    assert_eq!(names_in(dir.path()), ["out.md", "project"]);
}

#[test]
fn the_options_select_and_shape_as_the_facade_does() {
    let (_dir, root) = project();
    let selected = |more: &[&str]| {
        let mut arguments = at(&root, more);
        arguments.push("--json".into());
        let run = cfc(arguments);
        run.succeeded();
        embedded(&root, &run.json())
    };
    let all = [
        ".gitignore",
        "docs/guide.md",
        "notes.txt",
        "src/lib.rs",
        "src/main.rs",
    ];
    assert_eq!(selected(&[]), all);
    assert_eq!(selected(&["--ext", "rs"]), ["src/lib.rs", "src/main.rs"]);
    assert_eq!(
        selected(&["--ext", "rs", "--ext", "md"]),
        ["docs/guide.md", "src/lib.rs", "src/main.rs"]
    );
    assert_eq!(
        selected(&["--include", "docs/", "--include", "*.txt"]),
        ["docs/guide.md", "notes.txt"]
    );
    assert_eq!(selected(&["--name", "MAIN"]), ["src/main.rs"]);
    assert_eq!(selected(&["--name", "MAIN", "--case-sensitive"]), [""; 0]);
    assert_eq!(
        selected(&["--grep", "main"]),
        ["docs/guide.md", "notes.txt", "src/main.rs"]
    );
    assert_eq!(
        selected(&["--grep", "main", "--case-sensitive"]),
        ["notes.txt", "src/main.rs"]
    );
    assert_eq!(
        selected(&["--file", "src/lib.rs", "--file", "notes.txt"]),
        ["notes.txt", "src/lib.rs"]
    );
    assert_eq!(
        selected(&["--ignore", "src/", "--ignore", ".*"]),
        ["docs/guide.md", "notes.txt"]
    );
    assert!(selected(&["--no-ignore-files"]).contains(&"target/out.log".to_string()));
    assert_eq!(
        selected(&["--max-file-size", "16"]),
        [".gitignore", "notes.txt", "src/lib.rs"]
    );

    // The shape of the document: each option is the method of the facade it names.
    let document = |more: &[&str]| {
        let mut arguments = at(&root, more);
        arguments.push("-q".into());
        let run = cfc(arguments);
        run.succeeded();
        run.stdout().to_string()
    };
    let shaped = |shape: fn(Concat<'static>) -> Concat<'static>| {
        shape(facade(&root)).run().unwrap().document
    };
    assert_eq!(document(&["--no-tree"]), shaped(|run| run.tree(false)));
    assert_eq!(
        document(&["--absolute"]),
        shaped(|run| run.relative_paths(false))
    );
    assert_eq!(
        document(&["--binary-markers"]),
        shaped(|run| run.binary_markers(true))
    );
    assert_eq!(
        document(&["--tree-ignore", "docs/", "--prune-empty-dirs"]),
        shaped(|run| run.tree_ignore(["docs/"]).prune_empty_directories(true))
    );
    assert_ne!(document(&["--tree-ignore", "docs/"]), document(&[]));

    // Without a time the document is the same whenever it is made.
    let run = cfc([root.to_str().unwrap(), "--no-header", "-q"]);
    let without_header = Concat::new(&root).header(Header::None).run().unwrap();
    assert_eq!(run.stdout(), without_header.document);
}

// --- concat: the JSON -------------------------------------------------------

/// A repository as git sees it: nothing of `.git`, and for a directory below the
/// root of the repository the ignore files of the directories above it.
#[test]
fn a_repository_is_scanned_the_way_git_sees_it() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    let backend = repo.join("backend");
    fs::create_dir_all(repo.join(".git/info")).unwrap();
    fs::create_dir_all(&backend).unwrap();
    fs::write(
        repo.join(".git/config"),
        "[remote \"origin\"]\n\turl = https://user:hunter2@example.com/x.git\n",
    )
    .unwrap();
    fs::write(repo.join(".git/info/exclude"), "local.txt\n").unwrap();
    fs::write(repo.join(".gitignore"), ".env\n*.pem\n").unwrap();
    fs::write(backend.join(".env"), "TOKEN=hunter2\n").unwrap();
    fs::write(backend.join("server.pem"), "a key\n").unwrap();
    fs::write(backend.join("local.txt"), "mine\n").unwrap();
    fs::write(backend.join("app.rs"), "fn app() {}\n").unwrap();

    for arguments in [
        &["--json", "--include-document"][..],
        &["--json", "--include-document", "--no-ignore-files"],
    ] {
        let result = cfc(at(&repo, arguments)).succeeded().json();
        let document = result["document"].as_str().unwrap();
        assert!(!document.contains(".git\n") && !document.contains("origin"));
        assert!(embedded(&repo, &result)
            .iter()
            .all(|file| !file.starts_with(".git/")));
    }

    let of_the_repository = cfc(at(&repo, &["--json"])).succeeded().json();
    assert_eq!(
        embedded(&repo, &of_the_repository),
        [".gitignore", "backend/app.rs"]
    );
    let of_the_directory = cfc(at(&backend, &["--json", "--include-document"]))
        .succeeded()
        .json();
    assert_eq!(embedded(&backend, &of_the_directory), ["app.rs"]);
    assert!(!of_the_directory["document"]
        .as_str()
        .unwrap()
        .contains("hunter2"));
    // Without the ignore files, and for a file that is named.
    let all = cfc(at(&backend, &["--json", "--no-ignore-files"]))
        .succeeded()
        .json();
    assert_eq!(
        embedded(&backend, &all),
        [".env", "app.rs", "local.txt", "server.pem"]
    );
    let named = cfc(at(&backend, &["--json", "--file", ".env"]))
        .succeeded()
        .json();
    assert_eq!(embedded(&backend, &named), [".env"]);
}

/// What git prints when it runs at `home` in `directory`; `None` without git.
fn git_at_home(home: &Path, directory: &Path, arguments: &[&str]) -> Option<String> {
    let output = at_home(home, "git")
        .current_dir(directory)
        .args(arguments)
        .output()
        .ok()?;
    assert!(
        output.status.success(),
        "git {arguments:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    Some(String::from_utf8(output.stdout).unwrap())
}

/// The files git neither tracks nor ignores in `directory`, below it, sorted.
fn untracked_at_home(home: &Path, directory: &Path) -> Option<Vec<String>> {
    let listed = git_at_home(
        home,
        directory,
        &["ls-files", "--others", "--exclude-standard", "-z"],
    )?;
    let mut names: Vec<String> = listed
        .split('\0')
        .filter(|name| !name.is_empty())
        .map(str::to_string)
        .collect();
    names.sort();
    Some(names)
}

/// The files of the document a plan of `root` names, for a `cfc` at `home`.
fn planned_at_home(home: &Path, root: &Path) -> Vec<String> {
    let output = at_home(home, env!("CARGO_BIN_EXE_cfc"))
        .arg("plan")
        .arg(root)
        .arg("--json")
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let result: Value = serde_json::from_slice(&output.stdout).unwrap();
    files_where(root, &result, |file| file["in_document"] == true)
}

/// A repository inside `ROOT` has its exclude file between the ignore files and
/// the global gitignore, as every repository: a pattern in it takes back (`!`)
/// what the global gitignore hides. Nothing above `ROOT` takes anything back
/// here, so the walk of the run reads the global file, as nearly every run does.
#[test]
fn the_exclude_file_of_a_repository_inside_the_root_takes_back_from_the_global_gitignore() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let project = dir.path().join("project");
    let nested = project.join("tools").join("nested");
    fs::create_dir_all(home.join(".config/git")).unwrap();
    fs::create_dir_all(nested.join("src")).unwrap();
    fs::write(home.join(".config/git/ignore"), "*.secret\n").unwrap();
    // A repository git has made, or, without git, what makes a directory one.
    let has_git = git_at_home(&home, &nested, &["init", "--quiet"]).is_some();
    fs::create_dir_all(nested.join(".git/info")).unwrap();
    fs::write(
        nested.join(".git/info/exclude"),
        "!kept.secret\nlocal.txt\n",
    )
    .unwrap();
    for file in [
        "kept.secret",
        "other.secret",
        "local.txt",
        "src/kept.secret",
        "src/other.secret",
        "src/lib.rs",
    ] {
        fs::write(nested.join(file), "content\n").unwrap();
    }
    fs::write(project.join("kept.secret"), "content\n").unwrap();
    fs::write(project.join("notes.txt"), "content\n").unwrap();

    let of_the_repository = planned_at_home(&home, &nested);
    assert_eq!(
        of_the_repository,
        ["kept.secret", "src/kept.secret", "src/lib.rs"]
    );
    // From above it, the same files of it; the exclude file is no rule beside
    // its repository.
    assert_eq!(
        planned_at_home(&home, &project),
        [
            "notes.txt",
            "tools/nested/kept.secret",
            "tools/nested/src/kept.secret",
            "tools/nested/src/lib.rs"
        ]
    );
    assert_eq!(
        planned_at_home(&home, &nested.join("src")),
        ["kept.secret", "lib.rs"]
    );

    if !has_git {
        eprintln!("no git: the comparison with it is left out");
        return;
    }
    assert_eq!(Some(of_the_repository), untracked_at_home(&home, &nested));
}

/// The global gitignore of the user is the last ignore file to decide, for git
/// and for a run: a pattern of the repository takes back (`!`) what it hides,
/// also where the pattern is in a file above `ROOT`. Where there is a git to
/// run, the files of a run are those git lists there.
///
/// The global file is that of a home directory of the test, for `cfc` and for
/// git alike: nothing of the machine has a say.
#[test]
fn a_pattern_above_the_root_takes_back_what_the_global_gitignore_hides() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let repo = dir.path().join("repo");
    let backend = repo.join("backend");
    fs::create_dir_all(home.join(".config/git")).unwrap();
    fs::create_dir_all(backend.join("src")).unwrap();
    fs::create_dir_all(backend.join("only-global")).unwrap();
    fs::write(home.join(".config/git/ignore"), "*.secret\nonly-global/\n").unwrap();
    fs::write(repo.join(".gitignore"), "!kept.secret\n").unwrap();
    for file in [
        "app.rs",
        "kept.secret",
        "other.secret",
        "src/kept.secret",
        "src/other.secret",
        "only-global/notes.txt",
    ] {
        fs::write(backend.join(file), "content\n").unwrap();
    }
    // A repository git has made, or, without git, what makes a directory one.
    let has_git = git_at_home(&home, &repo, &["init", "--quiet"]).is_some();
    if !has_git {
        fs::create_dir_all(repo.join(".git")).unwrap();
    }
    let planned = |root: &Path| planned_at_home(&home, root);

    let of_the_directory = planned(&backend);
    assert_eq!(
        of_the_directory,
        ["app.rs", "kept.secret", "src/kept.secret"]
    );
    // The repository lists the same below the directory, and a directory below
    // it its part.
    assert_eq!(
        planned(&repo),
        [
            ".gitignore",
            "backend/app.rs",
            "backend/kept.secret",
            "backend/src/kept.secret"
        ]
    );
    assert_eq!(planned(&backend.join("src")), ["kept.secret"]);

    if !has_git {
        eprintln!("no git: the comparison with it is left out");
        return;
    }
    for (directory, of_the_run) in [
        (&backend, of_the_directory),
        (&backend.join("src"), vec!["kept.secret".to_string()]),
    ] {
        let as_git_sees_it = untracked_at_home(&home, directory).unwrap();
        assert_eq!(of_the_run, as_git_sees_it);
    }
}

/// A directory below a repository whose ignore file hides everything gives an
/// empty document, as git has it, and the run says which file did that: on
/// standard error, in `warnings`, and as an event.
#[test]
fn an_ignore_file_above_the_project_that_hides_everything_is_named() {
    let dir = tempfile::tempdir().unwrap();
    // As the temporary directory is spelled, which is not how the file system
    // resolves it on every system (`/var` on macOS, a short name on Windows): the
    // file is named the way the project was.
    let home = dir.path().join("home");
    let notes = home.join("dev/notes");
    fs::create_dir_all(&notes).unwrap();
    fs::create_dir_all(home.join(".git")).unwrap();
    fs::write(home.join(".gitignore"), "*\n").unwrap();
    fs::write(notes.join("a.md"), "# a\n").unwrap();
    let ignore_file = home.join(".gitignore");
    let expected = json!([{
        "kind": "ignored_from_above",
        "message": format!(
            "Every entry of the project is hidden by an ignore file above it, which git \
             applies to a directory of its repository: {}. Without the ignore files the \
             entries are listed.",
            ignore_file.display()
        ),
        "path": ignore_file,
    }]);

    for command in ["plan", "concat"] {
        let arguments = |more: &[&str]| {
            let mut arguments = vec![command.into()];
            arguments.extend(at(&notes, more));
            arguments
        };
        let result = cfc(arguments(&["--json"])).succeeded().json();
        assert_eq!(result["warnings"], expected, "{command}");
        assert_eq!(result["files"], json!([]));

        let run = cfc(arguments(&[]));
        run.succeeded();
        let warning = format!("cfc: {}\n", expected[0]["message"].as_str().unwrap());
        assert!(run.stderr.contains(&warning), "{}", run.stderr);
        let quiet = cfc(arguments(&["-q"]));
        assert_eq!(quiet.succeeded().stderr, "");

        let followed = cfc(arguments(&["--json", "--progress"]));
        let warnings: Vec<Value> = events_of(&followed.stderr)
            .into_iter()
            .filter(|event| event["event"] == "warning")
            .collect();
        assert_eq!(warnings.len(), 1, "{}", followed.stderr);
        assert_eq!(warnings[0]["kind"], "ignored_from_above");

        // Nothing to warn about without the ignore files, or for a file by name.
        for more in [
            &["--json", "--no-ignore-files"][..],
            &["--json", "--file", "a.md"],
        ] {
            let result = cfc(arguments(more)).succeeded().json();
            assert_eq!(result["warnings"], json!([]), "{more:?}");
            assert_eq!(embedded(&notes, &result), ["a.md"]);
        }
    }
}

/// Whoever runs `cfc` names what they want: a file of `.git` that is named is
/// embedded. (The MCP server, whose caller is a program, does not read it.)
#[test]
fn a_named_file_of_the_git_directory_is_embedded() {
    let (_dir, root) = project();
    fs::create_dir_all(root.join(".git")).unwrap();
    fs::write(root.join(".git/config"), "[core]\n\tbare = false\n").unwrap();

    let result = cfc(at(
        &root,
        &["--json", "--include-document", "--file", ".git/config"],
    ))
    .succeeded()
    .json();
    assert_eq!(embedded(&root, &result), [".git/config"]);
    assert!(result["document"]
        .as_str()
        .unwrap()
        .contains("bare = false"));
    assert_eq!(result["counts"], json!({"embedded": 1, "skipped": 0}));
    // Not named, it is no part of the project.
    let result = cfc(at(&root, &["--json"])).succeeded().json();
    assert!(!embedded(&root, &result).contains(&".git/config".to_string()));

    // Nor under another name: a link to it that the scan finds is left out, and
    // the result says so. Named, the link is read like the file.
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(".git/config", root.join("alias.txt")).unwrap();
        let result = cfc(at(&root, &["--json", "--include-document"]))
            .succeeded()
            .json();
        let document = result["document"].as_str().unwrap();
        assert!(!document.contains("bare = false") && !document.contains("alias.txt"));
        assert_eq!(
            files_where(&root, &result, |file| {
                file["skipped"]["reason"] == "vcs_metadata" && file["in_document"] == false
            }),
            ["alias.txt"]
        );
        let named = cfc(at(
            &root,
            &["--json", "--include-document", "--file", "alias.txt"],
        ))
        .succeeded()
        .json();
        assert_eq!(embedded(&root, &named), ["alias.txt"]);
        assert!(named["document"].as_str().unwrap().contains("bare = false"));
    }
}

/// `--tree selection` is the tree of the facade for the selection: the files of
/// the document and what leads to them. Without it the tree is that of the project.
#[test]
fn the_tree_shows_the_selection_on_request() {
    let (_dir, root) = project();
    let selected = ["--file", "src/main.rs", "--file", "docs"];
    let facade = || facade(&root).only_files(["src/main.rs", "docs"]);

    let run = cfc(at(
        &root,
        &[&selected[..], &["--tree", "selection"]].concat(),
    ));
    let expected = facade().tree_scope(TreeScope::Selection).run().unwrap();
    assert_eq!(run.succeeded().stdout(), expected.document);
    assert!(run.stdout().contains("└── 📄 main.rs\n"));
    assert!(!run.stdout().contains("notes.txt") && !run.stdout().contains("lib.rs"));

    for project_tree in [&[][..], &["--tree", "project"], &["--tree=project"]] {
        let run = cfc(at(&root, &[&selected[..], project_tree].concat()));
        assert_eq!(run.succeeded().stdout(), facade().run().unwrap().document);
        assert!(run.stdout().contains("📄 notes.txt\n"));
    }

    // A plan estimates the document of its run.
    let mut arguments = vec!["plan".into()];
    arguments.extend(at(
        &root,
        &[&selected[..], &["--tree", "selection", "--json"]].concat(),
    ));
    let plan = cfc(arguments).succeeded().json();
    let estimate = plan["estimated_bytes"].as_u64().unwrap();
    assert!(estimate >= expected.report.bytes && estimate < expected.report.bytes + 200);

    let run = cfc(at(&root, &["--tree", "selection", "--no-tree"]));
    assert_eq!(run.code, Some(2));
    let run = cfc(at(&root, &["--tree", "files", "--json"]));
    run.json_error(2, "usage");
}

/// `--file` and `--files-from` take directories: each stands for the files the
/// scan lists below it. One the scan does not list is reported, and the run goes
/// on.
#[test]
fn a_directory_is_named_like_a_file_and_stands_for_the_files_below_it() {
    let (_dir, root) = project();
    let expected = facade(&root)
        .only_files(["src", "docs/guide.md", "target"])
        .run()
        .unwrap();

    let run = cfc(at(
        &root,
        &[
            "--file",
            "src",
            "--file",
            "docs/guide.md",
            "--file",
            "target",
        ],
    ));
    assert_eq!(run.succeeded().stdout(), expected.document);

    let listed = cfc_with_input(
        at(&root, &["--files-from", "-", "--json"]),
        b"src/\ndocs/guide.md\ntarget\n",
    );
    let result = listed.succeeded().json();
    assert_eq!(
        embedded(&root, &result),
        ["docs/guide.md", "src/lib.rs", "src/main.rs"]
    );
    assert_eq!(
        files_where(&root, &result, |file| file["skipped"]["reason"]
            == "ignored"),
        ["target"]
    );
    let ignored = result["files"]
        .as_array()
        .unwrap()
        .iter()
        .find(|file| file["relative_path"] == "target")
        .unwrap();
    assert_eq!(
        ignored,
        &json!({
            "path": root.join("target"),
            "relative_path": "target",
            "display_path": ignored["display_path"],
            "size": null,
            "in_document": false,
            "skipped": {"reason": "ignored"},
        })
    );
    assert_eq!(result["counts"], json!({"embedded": 3, "skipped": 1}));

    // A plan says the same, and tells a person why nothing came of the directory.
    let mut arguments = vec!["plan".into()];
    arguments.extend(at(&root, &["--file", "src", "--file", "target"]));
    let plan = cfc(arguments);
    assert_eq!(plan.succeeded().stdout().lines().count(), 2);
    assert!(plan.stderr.contains("target"), "{}", plan.stderr);
    assert!(plan.stderr.contains("ignored"), "{}", plan.stderr);
}

#[test]
fn the_json_of_concat() {
    let (dir, root) = project();
    let output = dir.path().join("out.txt");

    let run = cfc(at(
        &root,
        &["--json", "--tokens", "-o", output.to_str().unwrap()],
    ));
    run.succeeded();
    assert_eq!(
        run.stderr, "",
        "with --json standard error is not written to"
    );
    let mut result = run.json();

    // What the fields say is what happened.
    let written = fs::read_to_string(&output).unwrap();
    assert_eq!(written, facade(&root).run().unwrap().document);
    assert_eq!(result["bytes"], written.len() as u64);
    let tokens = count_tokens(&written, &CancellationToken::new()).unwrap();
    assert_eq!(
        result["tokens"],
        json!({"encoding": "cl100k_base", "count": tokens})
    );
    assert_eq!(Path::new(result["output"].as_str().unwrap()), output);
    assert_eq!(Path::new(result["root"].as_str().unwrap()), root);
    // Paths are written the way of the platform, so their tokens depend on it.
    result["tokens"]["count"] = json!("[TOKENS]");
    insta::assert_snapshot!("concat", portable(&result, dir.path()));
}

#[test]
fn json_without_a_file_carries_the_document_only_on_request() {
    let (dir, root) = project();
    let document = facade(&root).run().unwrap().document;

    // Nobody asked for the document: the run reports, and writes it nowhere.
    let run = cfc(at(&root, &["--json", "--tokens"]));
    run.succeeded();
    let result = run.json();
    assert!(result["document"].is_null() && result["output"].is_null());
    assert_eq!(result["bytes"], document.len() as u64);
    let tokens = count_tokens(&document, &CancellationToken::new()).unwrap();
    assert_eq!(result["tokens"]["count"], tokens as u64);
    assert_eq!(result["counts"], json!({"embedded": 5, "skipped": 1}));
    assert_eq!(names_in(dir.path()), ["project"]);

    // In the JSON, on request; the counts are those of the streamed run.
    let run = cfc(at(&root, &["--json", "--tokens", "--include-document"]));
    run.succeeded();
    let with_document = run.json();
    assert_eq!(with_document["document"], document);
    assert_eq!(with_document["tokens"], result["tokens"]);
    assert_eq!(with_document["files"], result["files"]);

    // Not counted unless asked to.
    let run = cfc(at(&root, &["--json"]));
    assert!(run.json()["tokens"].is_null());

    // Standard output cannot be the JSON and the document.
    let run = cfc(at(&root, &["--json", "-o", "-"]));
    run.json_error(2, "usage");
}

#[test]
fn a_file_without_content_is_reported_with_its_reason() {
    let (_dir, root) = project();
    let run = cfc(at(
        &root,
        &[
            "--json",
            "--binary-markers",
            "--file",
            "logo.png",
            "--file",
            "gone.txt",
        ],
    ));
    run.succeeded();
    let result = run.json();
    let files = result["files"].as_array().unwrap();
    assert_eq!(files.len(), 2);
    // Named and missing: a marker in the document, and the reason here.
    assert!(files[0]["path"].as_str().unwrap().ends_with("gone.txt"));
    assert_eq!(files[0]["in_document"], true);
    assert_eq!(files[0]["skipped"]["reason"], "unreadable");
    assert!(files[0]["skipped"]["message"].is_string());
    assert_eq!(files[1]["skipped"], json!({"reason": "binary"}));
    assert_eq!(result["counts"], json!({"embedded": 0, "skipped": 2}));

    // Beyond the size limit: left out, with its size.
    let run = cfc(at(
        &root,
        &["--json", "--max-file-size", "16", "--ext", "md"],
    ));
    let result = run.json();
    assert_eq!(result["files"][0]["in_document"], false);
    assert_eq!(
        result["files"][0]["skipped"],
        json!({"reason": "too_large", "size": 18})
    );
}

// --- plan -------------------------------------------------------------------

#[test]
fn a_plan_lists_the_files_of_the_document_and_says_what_is_left_out() {
    let (_dir, root) = project();
    let run = cfc(["plan".as_ref(), root.as_os_str()]);
    run.succeeded();

    // The files of the document on standard output, one per line, as the document
    // names them.
    let listed: Vec<String> = run
        .stdout()
        .lines()
        .map(|line| line.replace('\\', "/"))
        .collect();
    assert_eq!(
        listed,
        [
            "project/.gitignore",
            "project/docs/guide.md",
            "project/notes.txt",
            "project/src/lib.rs",
            "project/src/main.rs"
        ]
    );
    let stderr = run.stderr.replace('\\', "/");
    assert!(
        stderr.contains("cfc: left out (binary): project/logo.png\n"),
        "{stderr}"
    );
    assert!(
        stderr.contains("cfc: 5 files selected (75 bytes), 1 left out, about "),
        "{stderr}"
    );

    let run = cfc([
        "plan".as_ref(),
        root.as_os_str(),
        "-q".as_ref(),
        "--ext".as_ref(),
        "rs".as_ref(),
    ]);
    assert_eq!(run.stdout().lines().count(), 2);
    assert_eq!(run.stderr, "");
}

#[test]
fn the_json_of_plan() {
    let (dir, root) = project();
    let mut arguments = vec!["plan".into()];
    arguments.extend(at(&root, &["--json", "--format", "xml"]));
    let run = cfc(arguments);
    run.succeeded();
    assert_eq!(run.stderr, "");
    let result = run.json();

    // The plan is that of the run with the same arguments: the same files, and an
    // estimate that is not below the document and close to it.
    let ran = cfc(at(&root, &["--json", "--format", "xml"])).json();
    assert_eq!(result["files"], ran["files"]);
    assert_eq!(result["root"], ran["root"]);
    let (estimated, bytes) = (
        result["estimated_bytes"].as_u64().unwrap(),
        ran["bytes"].as_u64().unwrap(),
    );
    assert!(
        (bytes..bytes + 1024).contains(&estimated),
        "{estimated} for {bytes}"
    );
    // The estimate counts the root as the XML names it, so it depends on where the
    // temporary directory is; it is checked against the document above.
    let mut result = result;
    result["estimated_bytes"] = Value::String("[checked above]".into());
    insta::assert_snapshot!("plan", portable(&result, dir.path()));
}

/// A plan generates nothing, so it cannot know what reading a file will bring: a
/// file that is named and not there is planned as named.
#[test]
fn a_plan_takes_a_named_file_as_named() {
    let (_dir, root) = project();
    let before = cfc(["plan".as_ref(), root.as_os_str(), "--json".as_ref()]).json();
    assert_eq!(embedded(&root, &before).len(), 5);
    let run = cfc([
        "plan".as_ref(),
        root.as_os_str(),
        "--json".as_ref(),
        "--file".as_ref(),
        "gone.txt".as_ref(),
    ]);
    run.succeeded();
    let result = run.json();
    // A file that is not there is planned as named; the run says what became of it.
    assert_eq!(embedded(&root, &result), ["gone.txt"]);
    assert_eq!(result["counts"], json!({"selected": 1, "left_out": 0}));
}

// --- tokens -----------------------------------------------------------------

#[test]
fn tokens_of_a_file_and_of_standard_input() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("text.txt");
    let text = "fn main() {\n    println!(\"Grüße, 世界 🙂\");\n}\n".repeat(50);
    fs::write(&file, &text).unwrap();
    let expected = count_tokens(&text, &CancellationToken::new()).unwrap();

    // The number alone, for a script.
    let run = cfc(["tokens".as_ref(), file.as_os_str()]);
    run.succeeded();
    assert_eq!(run.stdout(), format!("{expected}\n"));
    assert_eq!(run.stderr, "");

    for arguments in [&["tokens"][..], &["tokens", "-"][..]] {
        let run = cfc_with_input(arguments, text.as_bytes());
        run.succeeded();
        assert_eq!(run.stdout(), format!("{expected}\n"));
    }
    let run = cfc_with_input(["tokens"], b"");
    assert_eq!(run.stdout(), "0\n");

    let run = cfc_with_input(["tokens", "--json"], text.as_bytes());
    assert_eq!(
        run.json(),
        json!({
            "schema_version": 1,
            "command": "tokens",
            "input": null,
            "bytes": text.len(),
            "tokens": {"encoding": "cl100k_base", "count": expected},
        })
    );
}

#[test]
fn the_json_of_tokens() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("text.txt");
    fs::write(&file, "hello world\n").unwrap();
    let run = cfc(["tokens".as_ref(), "--json".as_ref(), file.as_os_str()]);
    run.succeeded();
    insta::assert_snapshot!("tokens", portable(&run.json(), dir.path()));
}

#[test]
fn tokens_of_what_is_no_text_or_not_there() {
    let dir = tempfile::tempdir().unwrap();
    let binary = dir.path().join("logo.png");
    fs::write(&binary, [0x89, b'P', b'N', b'G', 0xff, 0xfe]).unwrap();

    let run = cfc(["tokens".as_ref(), binary.as_os_str()]);
    assert_eq!(run.code, Some(1));
    assert_eq!(run.stdout(), "");
    assert!(run.stderr.contains("is not valid UTF-8"), "{}", run.stderr);

    let run = cfc(["tokens".as_ref(), binary.as_os_str(), "--json".as_ref()]);
    let error = run.json_error(1, "invalid_utf8");
    assert_eq!(Path::new(error["path"].as_str().unwrap()), binary);

    let run = cfc_with_input(["tokens", "--json"], b"half a character: \xc3");
    let error = run.json_error(1, "invalid_utf8");
    assert!(error["path"].is_null());

    let missing = dir.path().join("missing.txt");
    let run = cfc(["tokens".as_ref(), "--json".as_ref(), missing.as_os_str()]);
    let error = run.json_error(1, "io");
    assert_eq!(Path::new(error["path"].as_str().unwrap()), missing);
}

/// What `--tokens` counts while the document is streamed is what `cfc tokens`
/// counts for the file, and what the core counts for the text as a whole.
#[test]
fn the_tokens_of_a_streamed_document_are_those_of_the_document() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("big");
    fs::create_dir(&root).unwrap();
    // More than the megabyte a count is cut into pieces of, with characters of
    // every width at the cuts.
    for file in 0..40 {
        let line = format!("line {file}: äöü 日本語 🙂 <|endoftext|> \t x = {file};\n\n");
        fs::write(root.join(format!("file{file:02}.txt")), line.repeat(1500)).unwrap();
    }
    let output = dir.path().join("out.txt");

    let run = cfc(at(
        &root,
        &["--json", "--tokens", "-o", output.to_str().unwrap()],
    ));
    run.succeeded();
    let streamed = run.json()["tokens"]["count"].as_u64().unwrap();

    let document = fs::read_to_string(&output).unwrap();
    assert!(document.len() > 3 * 1024 * 1024);
    let whole = count_tokens(&document, &CancellationToken::new()).unwrap() as u64;
    assert_eq!(streamed, whole);

    let run = cfc(["tokens".as_ref(), output.as_os_str()]);
    assert_eq!(run.stdout(), format!("{whole}\n"));
    let run = cfc_with_input(["tokens"], document.as_bytes());
    assert_eq!(run.stdout(), format!("{whole}\n"));
}

// --- exit codes and errors --------------------------------------------------

#[test]
fn the_help_and_the_version_are_no_errors() {
    for arguments in [
        &["--help"][..],
        &["-h"],
        &["help"],
        &["concat", "--help"],
        &["plan", "-h"],
    ] {
        let run = cfc(arguments);
        run.succeeded();
        assert!(run.stdout().contains("Usage:"), "{arguments:?}");
        assert_eq!(run.stderr, "");
    }
    let run = cfc(["--version"]);
    run.succeeded();
    assert_eq!(run.stdout(), format!("cfc {}\n", env!("CARGO_PKG_VERSION")));
}

#[test]
fn a_command_line_that_is_none_ends_with_2() {
    let (_dir, root) = project();
    let root = root.to_str().unwrap();
    for arguments in [
        &[root, "--bogus"][..],
        &[root, "--format", "pdf"],
        &[root, "--no-header", "--timestamp", "now"],
        &[root, "--max-output", "lots"],
        &["plan"],
        &["plan", root, "--tokens"],
        &["tokens", "a", "b"],
    ] {
        let run = cfc(arguments);
        assert_eq!(run.code, Some(2), "{arguments:?}");
        assert_eq!(run.stdout(), "", "{arguments:?}");
        assert!(
            run.stderr.starts_with("error: "),
            "{arguments:?}: {}",
            run.stderr
        );

        // For a tool, in the form it reads.
        let run = cfc(arguments.iter().copied().chain(["--json"]));
        let error = run.json_error(2, "usage");
        assert!(error["path"].is_null());
    }
    // The document as a field of the JSON needs the JSON.
    let run = cfc([root, "--include-document"]);
    assert_eq!(run.code, Some(2));
    assert_eq!(run.stdout(), "");
    // Without arguments there is nothing to do but to explain.
    let run = cfc([""; 0]);
    assert_eq!(run.code, Some(2));
    assert!(run.stderr.contains("Usage:"));
}

#[test]
fn what_the_arguments_name_and_cannot_be_ends_with_2() {
    let (_dir, root) = project();

    let run = cfc(at(&root, &["--ignore", "a[", "--json"]));
    let error = run.json_error(2, "invalid_pattern");
    assert_eq!(error["pattern"], "a[");
    for option in ["--include", "--tree-ignore"] {
        cfc(at(&root, &[option, "{a", "--json"])).json_error(2, "invalid_pattern");
    }

    // A file that is not one of the project: beside it, or anywhere else.
    for outside in ["../other.txt", "src/../../other.txt"] {
        let run = cfc(at(&root, &["--file", outside, "--json"]));
        let error = run.json_error(2, "outside_project");
        assert!(error["message"]
            .as_str()
            .unwrap()
            .starts_with("Outside the project: "));
        assert!(error["path"].as_str().unwrap().ends_with("other.txt"));
    }
    let elsewhere = root.parent().unwrap().join("elsewhere.txt");
    let mut arguments = vec!["plan".into()];
    arguments.extend(at(
        &root,
        &["--json", "--file", elsewhere.to_str().unwrap()],
    ));
    cfc(arguments).json_error(2, "outside_project");

    // A directory is none of these: it stands for the files below it.
    let run = cfc(at(&root, &["--file", "src", "--json"]));
    assert_eq!(
        embedded(&root, &run.succeeded().json()),
        ["src/lib.rs", "src/main.rs"]
    );

    // For a person: one line on standard error, nothing on standard output.
    let run = cfc(at(&root, &["--file", "../other.txt"]));
    assert_eq!(run.code, Some(2));
    assert_eq!(run.stdout(), "");
    assert!(
        run.stderr.starts_with("cfc: Outside the project: "),
        "{}",
        run.stderr
    );
    assert_eq!(run.stderr.lines().count(), 1);
}

/// A scan does not follow a link to a directory, so what lies behind one is no part
/// of the project, and naming it does not make it one.
#[cfg(unix)]
#[test]
fn a_file_behind_a_linked_directory_is_refused() {
    let (dir, root) = project();
    let outside = dir.path().join("outside");
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join("secret.txt"), "not of the project\n").unwrap();
    std::os::unix::fs::symlink(&outside, root.join("linked")).unwrap();

    // The scan does not go there ...
    let run = cfc(at(&root, &["--json", "--include-document"]));
    run.succeeded();
    let result = run.json();
    assert!(!result["document"]
        .as_str()
        .unwrap()
        .contains("not of the project"));
    assert_eq!(embedded(&root, &result).len(), 5);

    // ... and neither does a name.
    for command in [None, Some("plan")] {
        let mut arguments: Vec<std::ffi::OsString> = command.iter().map(Into::into).collect();
        arguments.extend(at(&root, &["--json", "--file", "linked/secret.txt"]));
        let error = cfc(arguments).json_error(2, "outside_project");
        assert!(error["path"]
            .as_str()
            .unwrap()
            .ends_with("linked/secret.txt"));
    }
}

#[test]
fn a_failure_at_run_time_ends_with_1() {
    let (dir, root) = project();

    // No project there.
    let missing = dir.path().join("missing");
    for command in [None, Some("plan")] {
        let mut arguments: Vec<&std::ffi::OsStr> = command.iter().map(AsRef::as_ref).collect();
        arguments.extend([missing.as_os_str(), "--json".as_ref()]);
        let error = cfc(arguments).json_error(1, "io");
        assert_eq!(Path::new(error["path"].as_str().unwrap()), missing);
    }
    // A file is no project.
    let run = cfc([root.join("notes.txt").as_os_str()]);
    assert_eq!(run.code, Some(1));
    assert!(run.stderr.contains("not a directory"), "{}", run.stderr);
    assert_eq!(run.stdout(), "");

    // Nowhere to write the document to.
    let nowhere = dir.path().join("no/such/directory/out.txt");
    let run = cfc(at(&root, &["--json", "-o", nowhere.to_str().unwrap()]));
    let error = run.json_error(1, "write");
    assert_eq!(Path::new(error["path"].as_str().unwrap()), nowhere);
    let run = cfc(at(&root, &["--json", "-o", dir.path().to_str().unwrap()]));
    run.json_error(1, "write");
    assert_eq!(names_in(dir.path()), ["project"]);
}

/// A document beyond `--max-output` ends the run with 3, and leaves the file as it
/// was: no part of a document, and no temporary file beside it.
#[test]
fn a_document_beyond_its_limit_ends_with_3_and_leaves_the_file_alone() {
    let (dir, root) = project();
    let output = dir.path().join("out.txt");
    let full = facade(&root).run().unwrap().document;
    // Room for the header, the tree and some of the files, not for all of them.
    let limit = (full.len() - 40).to_string();
    let too_small = at(
        &root,
        &["--max-output", &limit, "-o", output.to_str().unwrap()],
    );

    // No file before, no file after.
    let run = cfc(&too_small);
    assert_eq!(run.code, Some(3));
    assert!(run
        .stderr
        .starts_with("cfc: The output would be larger than the limit of "));
    assert_eq!(run.stdout(), "");
    assert_eq!(names_in(dir.path()), ["project"]);

    // A document of a run before stays what it is.
    fs::write(&output, "the document of a run before").unwrap();
    let run = cfc(too_small
        .iter()
        .cloned()
        .chain(["--json".into(), "--tokens".into()]));
    let error = run.json_error(3, "output_too_large");
    assert_eq!(error["limit"], full.len() as u64 - 40);
    assert_eq!(
        fs::read_to_string(&output).unwrap(),
        "the document of a run before"
    );
    assert_eq!(names_in(dir.path()), ["out.txt", "project"]);

    // With room for it, the document replaces the one before.
    let limit = full.len().to_string();
    let run = cfc(at(
        &root,
        &["--max-output", &limit, "-o", output.to_str().unwrap()],
    ));
    run.succeeded();
    assert_eq!(fs::read_to_string(&output).unwrap(), full);
    assert_eq!(names_in(dir.path()), ["out.txt", "project"]);

    // With a unit, and for a plan: the plan tells, it does not fail.
    cfc(at(&root, &["--max-output", "1k"])).succeeded();
    let run = cfc(at(&root, &["--max-output", "0k"]));
    assert_eq!(run.code, Some(3));
    let mut arguments = vec!["plan".into()];
    arguments.extend(at(&root, &["--max-output", "1", "--json"]));
    cfc(arguments).succeeded();
}

/// A file name may hold a line end. The list of a plan is one line per file all
/// the same, on standard output and in what standard error says is left out, and
/// so is the line that heads the block of the file in the plain format: the path
/// is written as the tree writes a name. The JSON has the path as it is.
#[cfg(unix)]
#[test]
fn a_name_with_a_line_end_is_one_line_of_a_plan_and_of_the_plain_format() {
    let (_dir, root) = project();
    fs::write(root.join("src/new\nline.rs"), "fn new() {}\n").unwrap();
    fs::write(root.join("bro\rken\u{1b}[2J.png"), [0x89, b'P', 0, 1]).unwrap();

    let run = cfc(["plan".as_ref(), root.as_os_str()]);
    run.succeeded();
    let listed: Vec<&str> = run.stdout().lines().collect();
    assert_eq!(
        listed,
        [
            "project/.gitignore",
            "project/docs/guide.md",
            "project/notes.txt",
            "project/src/lib.rs",
            "project/src/main.rs",
            "project/src/new\\nline.rs"
        ]
    );
    assert!(
        run.stderr
            .contains("cfc: left out (binary): project/bro\\rken\\u{1b}[2J.png\n"),
        "{}",
        run.stderr
    );
    assert!(!run.stderr.contains(['\r', '\u{1b}']), "{}", run.stderr);

    // A failure that names a path is one line as well, and so is a path whose
    // characters would turn the direction of the text around.
    let run = cfc([
        "plan".as_ref(),
        root.join("no\nsuch\u{202e}dir").as_os_str(),
    ]);
    assert_eq!(run.code, Some(1), "{}", run.stderr);
    assert_eq!(run.stderr.lines().count(), 1, "{}", run.stderr);
    assert!(
        run.stderr.contains("no\\nsuch\\u{202e}dir"),
        "{}",
        run.stderr
    );

    // The paths as they are: for a program.
    let planned = cfc(["plan".as_ref(), root.as_os_str(), "--json".as_ref()]).json();
    let shown: Vec<&str> = planned["files"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|file| file["display_path"].as_str())
        .collect();
    assert!(shown.contains(&"project/src/new\nline.rs"), "{shown:?}");
    assert!(
        shown.contains(&"project/bro\rken\u{1b}[2J.png"),
        "{shown:?}"
    );

    // The document: one line heads the block, and no line is a path that is not
    // there.
    let run = cfc([
        root.as_os_str(),
        "--no-tree".as_ref(),
        "--no-header".as_ref(),
        "--ext".as_ref(),
        "rs".as_ref(),
    ]);
    run.succeeded();
    let document = run.stdout();
    assert!(
        document.contains("\nproject/src/new\\nline.rs\n===FILE-START===\nfn new() {}\n"),
        "{document}"
    );
    assert_eq!(document.matches("===FILE-START===").count(), 3);
    assert_eq!(
        document.lines().filter(|line| *line == "line.rs").count(),
        0
    );
}

/// A name that is not valid Unicode cannot be written into JSON as it is: the
/// result is JSON all the same, with the path that is shown and without the exact
/// one.
#[cfg(unix)]
#[test]
fn a_name_that_is_not_unicode_does_not_break_the_json() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    let (_dir, root) = project();
    let name = OsStr::from_bytes(b"caf\xe9.txt");
    if fs::write(root.join(name), "au lait\n").is_err() {
        // The file system takes no such name (APFS): nothing to test here.
        return;
    }
    for command in [None, Some("plan")] {
        let mut arguments: Vec<&OsStr> = command.iter().map(AsRef::as_ref).collect();
        arguments.extend([root.as_os_str(), "--json".as_ref()]);
        let run = cfc(arguments);
        run.succeeded();
        let result = run.json();
        let files = result["files"].as_array().unwrap();
        let file = files.iter().find(|file| file["path"].is_null()).unwrap();
        assert_eq!(file["display_path"], "project/caf\u{fffd}.txt");
        assert_eq!(file["in_document"], true);
        assert_eq!(files.len(), 7);
    }
}

// --- the output file in the project ------------------------------------------

/// A document that is written into the project is no part of the project: the next
/// run does not embed the one before, so a document does not grow from run to run,
/// and what is being written beside it is not embedded either.
#[test]
fn an_output_file_in_the_project_is_left_out_of_the_document() {
    let (_dir, root) = project();
    let expected = facade(&root).run().unwrap().document;
    let output = root.join("out.txt");
    let arguments = at(&root, &["-o", output.to_str().unwrap()]);

    // The first run: nothing to leave out, nothing to say.
    let run = cfc(&arguments);
    run.succeeded();
    assert_eq!(fs::read_to_string(&output).unwrap(), expected);
    assert!(
        run.stderr.starts_with("cfc: 5 files embedded"),
        "{}",
        run.stderr
    );

    // The runs after it: the same document, and a word about why.
    for _ in 0..2 {
        let run = cfc(&arguments);
        run.succeeded();
        assert_eq!(fs::read_to_string(&output).unwrap(), expected);
        assert!(
            run.stderr.starts_with(
                "cfc: The output file is a file of the project and was left out of the document: "
            ),
            "{}",
            run.stderr
        );
        assert!(
            run.stderr.contains("\ncfc: 5 files embedded"),
            "{}",
            run.stderr
        );
    }

    let run = cfc(arguments.iter().cloned().chain(["--json".into()]));
    run.succeeded();
    let result = run.json();
    assert_eq!(fs::read_to_string(&output).unwrap(), expected);
    assert_eq!(embedded(&root, &result).len(), 5);
    let warnings = result["warnings"].as_array().unwrap();
    assert_eq!(warnings.len(), 1);
    assert_eq!(warnings[0]["kind"], "output_in_project");
    assert_eq!(Path::new(warnings[0]["path"].as_str().unwrap()), output);

    // Nothing is left beside the document, and a run that writes elsewhere takes
    // the file for what it is then: a file of the project.
    assert!(names_in(&root).contains(&"out.txt".to_string()));
    assert!(names_in(&root).iter().all(|name| !name.ends_with(".tmp")));
    let run = cfc(at(&root, &["--json"]));
    let result = run.json();
    assert!(embedded(&root, &result).contains(&"out.txt".to_string()));
    assert_eq!(result["warnings"], json!([]));
}

/// The same where the output file is named by a link in the project: neither the
/// link nor the file behind it is embedded, so the document stays what it is from
/// run to run.
#[cfg(unix)]
#[test]
fn an_output_file_behind_a_link_in_the_project_is_left_out_as_well() {
    let (_dir, root) = project();
    let expected = facade(&root).run().unwrap().document;
    let link = root.join("latest.txt");
    std::os::unix::fs::symlink("out.txt", &link).unwrap();

    let arguments = at(&root, &["-o", link.to_str().unwrap(), "--json"]);
    let mut sizes = Vec::new();
    for run_number in 0..4 {
        let run = cfc(&arguments);
        run.succeeded();
        let result = run.json();
        sizes.push(result["bytes"].as_u64().unwrap());
        assert_eq!(embedded(&root, &result).len(), 5, "run {run_number}");
        // Said once per run, whatever was left out for it: the link (an entry of
        // the project from the start), or the link and the document behind it.
        let warnings = result["warnings"].as_array().unwrap();
        assert_eq!(warnings.len(), 1, "run {run_number}");
        assert_eq!(Path::new(warnings[0]["path"].as_str().unwrap()), link);
        assert!(fs::symlink_metadata(&link)
            .unwrap()
            .file_type()
            .is_symlink());
    }
    // The first run finds the link leading nowhere, the later ones find it leading
    // to the document: it is left out either way, with what it leads to, so every
    // run writes the document of the project without them.
    assert_eq!(sizes, [expected.len() as u64; 4]);
    assert_eq!(fs::read_to_string(root.join("out.txt")).unwrap(), expected);
}

/// What a run that was killed left beside the output file is no document either: a
/// temporary file is known by its name and left out, whichever run it was of.
#[test]
fn temporary_files_of_other_runs_are_not_embedded() {
    let (_dir, root) = project();
    let expected = facade(&root).run().unwrap().document;
    fs::write(
        root.join(".out.txt.4711.0.tmp"),
        "half a document of a run that was killed\n",
    )
    .unwrap();
    let output = root.join("out.txt");

    let run = cfc(at(&root, &["-o", output.to_str().unwrap(), "--json"]));
    run.succeeded();
    let result = run.json();
    assert_eq!(fs::read_to_string(&output).unwrap(), expected);
    assert_eq!(embedded(&root, &result).len(), 5);
    // Nothing a caller would have expected in the document: no warning.
    assert_eq!(result["warnings"], json!([]));
    // It is left where it is: it may be the file of a run that is still writing.
    assert!(root.join(".out.txt.4711.0.tmp").exists());

    // Without the output file beside it, it is a file of the project like any other.
    let result = cfc(at(&root, &["--json"])).json();
    assert!(embedded(&root, &result).contains(&".out.txt.4711.0.tmp".to_string()));
}

/// A link to a directory is an entry of the project without content. The plan, the
/// result and the progress of a run speak of the same entries: the link is counted
/// by each of them, and the count of the progress gets to its end.
#[cfg(unix)]
#[test]
fn a_link_to_a_directory_is_counted_alike_by_plan_result_and_progress() {
    let (dir, root) = project();
    let elsewhere = dir.path().join("elsewhere");
    fs::create_dir(&elsewhere).unwrap();
    fs::write(elsewhere.join("inside.txt"), "not of the project\n").unwrap();
    std::os::unix::fs::symlink(&elsewhere, root.join("linked")).unwrap();

    let mut arguments = vec!["plan".into()];
    arguments.extend(at(&root, &["--json"]));
    let planned = cfc(arguments).json();
    let run = cfc(at(&root, &["--json", "--progress", "--include-document"]));
    run.succeeded();
    let result = run.json();

    let paths = |value: &Value| -> Vec<String> {
        let files = value["files"].as_array().unwrap();
        files
            .iter()
            .map(|file| file["relative_path"].as_str().unwrap().to_string())
            .collect()
    };
    assert_eq!(paths(&planned), paths(&result));
    assert_eq!(planned["counts"]["selected"], 6);
    assert_eq!(result["counts"], json!({"embedded": 5, "skipped": 2}));
    let link = result["files"]
        .as_array()
        .unwrap()
        .iter()
        .find(|file| file["relative_path"] == "linked");
    let link = link.unwrap();
    assert_eq!(link["skipped"], json!({"reason": "directory"}));
    assert_eq!(link["in_document"], false);

    let events = events_of(&run.stderr);
    let files: Vec<&Value> = events
        .iter()
        .filter(|event| event["event"] == "file")
        .collect();
    assert_eq!(files.len(), 6);
    assert_eq!(files.last().unwrap()["index"], 6);
    assert!(files.iter().all(|file| file["total"] == 6));
    let passed_over: Vec<&&Value> = files
        .iter()
        .filter(|file| file["skipped"] == "directory")
        .collect();
    assert_eq!(passed_over.len(), 1);
    assert_eq!(passed_over[0]["display_path"], "project/linked");

    // The document has no block for it and nothing of what lies behind it.
    let document = result["document"].as_str().unwrap();
    assert!(!document.contains("not of the project"));
    assert!(!document.contains("project/linked\n==="));
}

/// A link to a file that does not exist yet leads to that file: the file is
/// written, the link stays a link.
#[cfg(unix)]
#[test]
fn a_link_to_a_file_that_is_not_there_is_followed() {
    let (dir, root) = project();
    let link = dir.path().join("link.txt");
    std::os::unix::fs::symlink("real.txt", &link).unwrap();

    cfc(at(&root, &["-o", link.to_str().unwrap()])).succeeded();

    assert!(fs::symlink_metadata(&link)
        .unwrap()
        .file_type()
        .is_symlink());
    let expected = facade(&root).run().unwrap().document;
    assert_eq!(
        fs::read_to_string(dir.path().join("real.txt")).unwrap(),
        expected
    );
    assert_eq!(names_in(dir.path()), ["link.txt", "project", "real.txt"]);
}

/// The permissions of a file that is replaced are those of the new one.
#[cfg(unix)]
#[test]
fn a_file_that_is_replaced_keeps_its_permissions() {
    use std::os::unix::fs::PermissionsExt;
    let (dir, root) = project();
    let output = dir.path().join("out.txt");
    fs::write(&output, "before").unwrap();
    fs::set_permissions(&output, fs::Permissions::from_mode(0o600)).unwrap();

    cfc(at(&root, &["-o", output.to_str().unwrap()])).succeeded();

    assert_eq!(
        fs::metadata(&output).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert_ne!(fs::read_to_string(&output).unwrap(), "before");
}

// --- lists of files, sizes, progress, version --------------------------------

#[test]
fn the_files_of_a_run_can_be_listed_in_a_file_or_on_standard_input() {
    let (dir, root) = project();
    let selected = |more: &[&str], input: &[u8]| {
        let mut arguments = at(&root, more);
        arguments.push("--json".into());
        let run = cfc_with_input(arguments, input);
        run.succeeded();
        embedded(&root, &run.json())
    };

    // One path per line, with either line end; a path as `--file` takes it.
    let list = dir.path().join("list.txt");
    let absolute = root.join("notes.txt");
    fs::write(&list, format!("src/lib.rs\r\n\n{}\n", absolute.display())).unwrap();
    let from_file = ["--files-from", list.to_str().unwrap()];
    assert_eq!(selected(&from_file, b""), ["notes.txt", "src/lib.rs"]);

    // From standard input, ended by NUL bytes or by line ends; on top of --file.
    assert_eq!(
        selected(
            &["--files-from", "-", "-0"],
            b"src/main.rs\0docs/guide.md\0"
        ),
        ["docs/guide.md", "src/main.rs"]
    );
    assert_eq!(
        selected(
            &["--files-from", "-", "--file", "notes.txt"],
            b"src/main.rs\n"
        ),
        ["notes.txt", "src/main.rs"]
    );
    // The other filters still apply to what is listed.
    assert_eq!(
        selected(
            &["--files-from", "-", "--ext", "rs"],
            b"src/main.rs\nnotes.txt\n"
        ),
        ["src/main.rs"]
    );
    // A list that names nothing selects nothing, which is not "everything".
    assert_eq!(selected(&["--files-from", "-"], b""), [""; 0]);

    // A plan takes the same list; what it reports can be fed back as one.
    let mut arguments = vec!["plan".into()];
    arguments.extend(at(&root, &["--json", "--files-from", "-"]));
    let planned = cfc_with_input(&arguments, b"src/lib.rs\nsrc/main.rs\n").json();
    let relative: Vec<&str> = planned["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|file| file["relative_path"].as_str().unwrap())
        .collect();
    assert_eq!(relative, ["src/lib.rs", "src/main.rs"]);
    let again = cfc_with_input(&arguments, relative.join("\n").as_bytes()).json();
    assert_eq!(again["files"], planned["files"]);

    // What cannot be: a list that is not there, a path that is not of the project.
    let missing = dir.path().join("missing.txt");
    let run = cfc(at(
        &root,
        &["--json", "--files-from", missing.to_str().unwrap()],
    ));
    let error = run.json_error(1, "io");
    assert_eq!(Path::new(error["path"].as_str().unwrap()), missing);
    let run = cfc_with_input(
        at(&root, &["--json", "--files-from", "-"]),
        b"../other.txt\n",
    );
    run.json_error(2, "outside_project");
}

#[test]
fn files_are_reported_with_their_path_from_the_root_and_their_size() {
    let (_dir, root) = project();
    let result = cfc(at(&root, &["--json"])).json();
    let files: Vec<(&str, u64, bool)> = result["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|file| {
            (
                file["relative_path"].as_str().unwrap(),
                file["size"].as_u64().unwrap(),
                file["in_document"].as_bool().unwrap(),
            )
        })
        .collect();
    // With `/` on every platform, and the sizes of the files on disk.
    assert_eq!(
        files,
        [
            (".gitignore", 8, true),
            ("docs/guide.md", 18, true),
            ("logo.png", 7, false),
            ("notes.txt", 12, true),
            ("src/lib.rs", 16, true),
            ("src/main.rs", 21, true),
        ]
    );

    // A plan adds them up for the files of the document.
    let planned = cfc(["plan".as_ref(), root.as_os_str(), "--json".as_ref()]).json();
    assert_eq!(planned["total_bytes"], 8 + 18 + 12 + 16 + 21);
    // A file that is named and not there has no size.
    let run = cfc(at(&root, &["--json", "--file", "gone.txt"]));
    assert!(run.json()["files"][0]["size"].is_null());
}

/// The lines `--progress` writes to standard error.
fn events_of(stderr: &str) -> Vec<Value> {
    stderr
        .lines()
        .map(|line| serde_json::from_str(line).unwrap_or_else(|_| panic!("an event: {line:?}")))
        .collect()
}

#[test]
fn progress_is_reported_as_events_on_standard_error() {
    let (dir, root) = project();
    let output = dir.path().join("out.txt");

    // With the result as JSON: two streams, each for a program.
    let run = cfc(at(
        &root,
        &["--progress", "--json", "-o", output.to_str().unwrap()],
    ));
    run.succeeded();
    let result = run.json();
    let events = events_of(&run.stderr);
    assert!(events.iter().all(|event| event["event"].is_string()));
    let files: Vec<&Value> = events
        .iter()
        .filter(|event| event["event"] == "file")
        .collect();
    assert_eq!(files.len(), 5);
    for (position, file) in files.iter().enumerate() {
        assert_eq!(file["index"], position as u64 + 1);
        assert_eq!(file["total"], 5);
        assert!(file["skipped"].is_null());
    }
    let shown: Vec<String> = files
        .iter()
        .map(|file| file["display_path"].as_str().unwrap().replace('\\', "/"))
        .collect();
    assert_eq!(shown[0], "project/.gitignore");
    assert_eq!(shown[4], "project/src/main.rs");
    // The document grows to what the result says it weighs, less what closes it.
    let last = files[4]["bytes"].as_u64().unwrap();
    assert!(last <= result["bytes"].as_u64().unwrap() && last > 600);

    // Without --json the document is where it was asked for, and standard error
    // holds events only: no summary.
    let run = cfc(at(&root, &["--progress"]));
    run.succeeded();
    assert_eq!(run.stdout(), facade(&root).run().unwrap().document);
    assert_eq!(
        events_of(&run.stderr)
            .iter()
            .filter(|e| e["event"] == "file")
            .count(),
        5
    );

    // A marker is named, a plan has no files to report, a failure is the last event.
    let run = cfc(at(&root, &["--progress", "-q", "--json"]));
    assert_eq!(
        run.code,
        Some(2),
        "--progress and --quiet exclude each other"
    );
    let run = cfc(at(&root, &["--progress", "--json", "--file", "gone.txt"]));
    let marker = events_of(&run.stderr);
    assert_eq!(marker.last().unwrap()["skipped"], "unreadable");
    let run = cfc(["plan".as_ref(), root.as_os_str(), "--progress".as_ref()]);
    run.succeeded();
    assert!(events_of(&run.stderr)
        .iter()
        .all(|event| event["event"] == "scan"));

    let missing = dir.path().join("missing");
    let run = cfc([missing.as_os_str(), "--progress".as_ref()]);
    assert_eq!(run.code, Some(1));
    let failed = events_of(&run.stderr);
    let error = failed.last().unwrap();
    assert_eq!(error["event"], "error");
    assert_eq!(error["kind"], "io");
    assert_eq!(Path::new(error["path"].as_str().unwrap()), missing);
    // And with --json the same failure is the result as well.
    let run = cfc([
        missing.as_os_str(),
        "--progress".as_ref(),
        "--json".as_ref(),
    ]);
    assert_eq!(run.code, Some(1));
    assert_eq!(run.json()["error"]["kind"], "io");
    assert_eq!(events_of(&run.stderr).last().unwrap()["event"], "error");
}

#[test]
fn the_version_and_what_this_cfc_can_do() {
    let run = cfc(["version"]);
    run.succeeded();
    assert_eq!(run.stdout(), format!("cfc {}\n", env!("CARGO_PKG_VERSION")));

    let run = cfc(["version", "--json"]);
    run.succeeded();
    let mut result = run.json();
    assert_eq!(result["version"], env!("CARGO_PKG_VERSION"));
    result["version"] = json!("[VERSION]");
    insta::assert_snapshot!("version", serde_json::to_string_pretty(&result).unwrap());
}

// --- details of failures -----------------------------------------------------

/// What is wrong with a command line is one line in the JSON, and a path is
/// absolute however it was named.
#[test]
fn an_error_is_one_line_and_names_an_absolute_path() {
    let (dir, root) = project();
    let run = cfc([root.to_str().unwrap(), "--bogus", "--json"]);
    let error = run.json_error(2, "usage");
    let message = error["message"].as_str().unwrap();
    assert_eq!(message, "unexpected argument '--bogus' found");

    // Named relative to the working directory of the run.
    let relative = |arguments: &[&str]| {
        let output = Command::new(env!("CARGO_BIN_EXE_cfc"))
            .args(arguments)
            .current_dir(dir.path())
            .stdin(Stdio::null())
            .output()
            .unwrap();
        let value: Value = serde_json::from_slice(&output.stdout).unwrap();
        (output.status.code(), value["error"].clone())
    };
    let ends_in_the_directory = |path: &Value, name: &str| {
        let path = Path::new(path.as_str().unwrap());
        assert!(path.is_absolute(), "{path:?}");
        assert!(path.ends_with(name), "{path:?}");
    };
    let (code, error) = relative(&["missing", "--json"]);
    assert_eq!((code, error["kind"].as_str()), (Some(1), Some("io")));
    ends_in_the_directory(&error["path"], "missing");
    let (code, error) = relative(&["tokens", "missing.txt", "--json"]);
    assert_eq!((code, error["kind"].as_str()), (Some(1), Some("io")));
    ends_in_the_directory(&error["path"], "missing.txt");
    let (code, error) = relative(&["project", "--json", "-o", "no/such/out.txt"]);
    assert_eq!((code, error["kind"].as_str()), (Some(1), Some("write")));
    ends_in_the_directory(&error["path"], "out.txt");
}

// --- a reader that goes away, a run that is told to end ----------------------

/// A project whose document is far larger than a pipe and the buffers in front of
/// it hold: a run that writes it into a pipe nobody reads does not get to its end.
fn large_project(dir: &Path) -> PathBuf {
    let root = dir.join("big");
    fs::create_dir(&root).unwrap();
    let content = "a line of text that fills the pipe\n".repeat(4096);
    for file in 0..200 {
        fs::write(root.join(format!("file{file:03}.txt")), &content).unwrap();
    }
    root
}

/// The size of a file of [`large_project`].
#[cfg(unix)]
const LARGE_FILE: usize = 35 * 4096;

/// `cfc . | head`: the reader has what it wanted and goes. That is no failure to
/// report: the run ends quietly, with the code of a process the pipe ended.
#[test]
fn a_reader_that_closes_the_pipe_ends_the_run_quietly() {
    use std::io::Read;

    let dir = tempfile::tempdir().unwrap();
    let root = large_project(dir.path());
    let mut child = Command::new(env!("CARGO_BIN_EXE_cfc"))
        .arg(&root)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // The reader takes the beginning of the document and leaves. The run is held
    // by the pipe until then, and finds it closed at its next write.
    let mut stdout = child.stdout.take().unwrap();
    let mut first = [0u8; 1];
    stdout.read_exact(&mut first).unwrap();
    drop(stdout);
    let output = child.wait_with_output().unwrap();

    assert_eq!(output.status.code(), Some(141));
    assert_eq!(String::from_utf8(output.stderr).unwrap(), "");
}

/// The same for every command and for the JSON: whatever was to be written, a
/// reader that is gone is not told about it.
///
/// Each of these runs reads standard input to its end before it writes, so the
/// reader is certain to be gone by then.
#[test]
fn every_command_ends_quietly_when_its_reader_is_gone() {
    let (_dir, root) = project();
    let root = root.to_str().unwrap();
    let runs: [(&[&str], &[u8]); 5] = [
        (&["tokens"], b"some text\n"),
        (&["tokens", "--json"], b"some text\n"),
        (&["plan", root, "--files-from", "-"], b"notes.txt\n"),
        (
            &["plan", root, "--files-from", "-", "--json"],
            b"notes.txt\n",
        ),
        (&[root, "--files-from", "-", "--json"], b"notes.txt\n"),
    ];
    for (arguments, input) in runs {
        let mut child = Command::new(env!("CARGO_BIN_EXE_cfc"))
            .args(arguments)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        drop(child.stdout.take());
        let mut stdin = child.stdin.take().unwrap();
        stdin.write_all(input).unwrap();
        drop(stdin);
        let output = child.wait_with_output().unwrap();

        assert_eq!(output.status.code(), Some(141), "{arguments:?}");
        assert_eq!(
            String::from_utf8(output.stderr).unwrap(),
            "",
            "{arguments:?}"
        );
    }
}

/// Sends `signal` to `child`.
#[cfg(unix)]
fn send(child: &std::process::Child, signal: libc::c_int) {
    // SAFETY: a signal for the child of this test, which is alive: it has not been
    // waited for.
    let sent = unsafe { libc::kill(child.id() as libc::pid_t, signal) };
    assert_eq!(sent, 0);
}

/// Ctrl-C cancels the run: it ends with 130, and says so.
///
/// No waiting for a moment: the run is held where it is by its own output (the pipe
/// is full and nobody reads), interrupted there, and let go once it has said that it
/// noticed.
#[cfg(unix)]
#[test]
fn an_interrupt_cancels_the_run_and_ends_it_with_130() {
    use std::io::{BufRead, BufReader, Read};

    let dir = tempfile::tempdir().unwrap();
    let root = large_project(dir.path());
    let mut child = Command::new(env!("CARGO_BIN_EXE_cfc"))
        .arg(&root)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdout = child.stdout.take().unwrap();
    let mut stderr = BufReader::new(child.stderr.take().unwrap());

    // The document has begun: the run is past the point where it starts to listen
    // for the interrupt, and it will not get far, as nobody takes what it writes.
    let mut first = [0u8; 1];
    stdout.read_exact(&mut first).unwrap();
    send(&child, libc::SIGINT);
    // It has noticed, and its run is cancelled.
    let mut noticed = String::new();
    stderr.read_line(&mut noticed).unwrap();
    assert_eq!(noticed, "cfc: interrupted, stopping\n");

    // Now it may go on, which it does not for long.
    let mut written = Vec::new();
    stdout.read_to_end(&mut written).unwrap();
    let mut rest = String::new();
    stderr.read_to_string(&mut rest).unwrap();
    let status = child.wait().unwrap();

    assert_eq!(status.code(), Some(130), "{rest}");
    assert_eq!(rest, "cfc: Operation was cancelled by the user\n");
    // It ended early, with whole files only.
    assert!(written.len() < 100 * LARGE_FILE, "{} bytes", written.len());
}

/// A run that is told to end (SIGTERM is what `kill` sends, and what a tool sends
/// that stops its child; SIGHUP what a terminal sends that goes away) ends like one
/// that is interrupted: with 130, and without the temporary file it was writing.
///
/// The run is held by its own progress report: nobody reads standard error after
/// the first file, so it stops with the document half written, and is let go once
/// the signal is on its way.
#[cfg(unix)]
#[test]
fn a_run_that_is_told_to_end_removes_what_it_was_writing() {
    use std::io::{BufRead, BufReader};

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("many");
    fs::create_dir(&root).unwrap();
    // More files than a pipe holds events for.
    for file in 0..4000 {
        let name = format!("a-file-with-a-name-that-takes-some-room-in-an-event-{file:04}.txt");
        fs::write(root.join(name), "text\n").unwrap();
    }
    let output = dir.path().join("out.txt");

    for signal in [libc::SIGTERM, libc::SIGHUP] {
        fs::write(&output, "the document of a run before").unwrap();
        let mut child = Command::new(env!("CARGO_BIN_EXE_cfc"))
            .arg(&root)
            .args(["--progress", "--json", "-o"])
            .arg(&output)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut stderr = BufReader::new(child.stderr.take().unwrap());

        // Up to the first file of the document: the temporary file is there, and
        // the document in it is far from complete.
        let mut line = String::new();
        loop {
            line.clear();
            assert_ne!(stderr.read_line(&mut line).unwrap(), 0, "the run goes on");
            let event: Value = serde_json::from_str(&line).unwrap();
            if event["event"] == "file" {
                assert_eq!(event["total"], 4000);
                break;
            }
        }
        let beside = names_in(dir.path());
        assert!(
            beside
                .iter()
                .any(|name| name.starts_with(".out.txt.") && name.ends_with(".tmp")),
            "{beside:?}"
        );
        send(&child, signal);

        // It says that it is ending, and how it ended.
        let rest: Vec<Value> = stderr
            .lines()
            .map(|line| serde_json::from_str(&line.unwrap()).unwrap())
            .collect();
        assert!(rest.iter().any(|event| event["event"] == "cancelling"));
        assert!(rest.iter().filter(|event| event["event"] == "file").count() < 3999);
        let last = rest.last().unwrap();
        assert_eq!(
            (last["event"].as_str(), last["kind"].as_str()),
            (Some("error"), Some("cancelled"))
        );
        let result = child.wait_with_output().unwrap();
        assert_eq!(result.status.code(), Some(130));
        let error: Value = serde_json::from_slice(&result.stdout).unwrap();
        assert_eq!(error["error"]["kind"], "cancelled");

        // Nothing of it is left, and the document of the run before is untouched.
        assert_eq!(names_in(dir.path()), ["many", "out.txt"]);
        assert_eq!(
            fs::read_to_string(&output).unwrap(),
            "the document of a run before"
        );
    }
}

// --- the changed files ---------------------------------------------------------

/// The project of these tests as a repository with one commit, and a working tree
/// in which a file was modified, one deleted, one renamed and one added. `None`
/// on a machine without git.
fn changed_project() -> Option<(TempDir, PathBuf)> {
    let (dir, root) = project();
    let repository = cfc_test_support::repository::Repository::init(&root)?;
    repository.commit_all("first");
    repository.git(&["tag", "v1"]);
    repository.write("notes.txt", "main points\nand more\n");
    fs::remove_file(root.join("docs/guide.md")).unwrap();
    repository.git(&["mv", "src/lib.rs", "src/library.rs"]);
    repository.write("src/new file \u{fc}.rs", "fn new() {}\n");
    repository.write("target/more.log", "built again\n");
    Some((dir, root))
}

/// The files of a result with what became of each: `kind path`, with the name a
/// renamed file had.
fn changes(result: &Value) -> Vec<String> {
    result["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|file| {
            let mut line = format!(
                "{} {}",
                file["change"]["kind"].as_str().unwrap(),
                file["relative_path"].as_str().unwrap()
            );
            if let Some(from) = file["change"]["from"].as_str() {
                line += &format!(" <- {from}");
            }
            line
        })
        .collect()
}

#[test]
fn the_changed_files_are_those_git_tells_and_the_document_is_that_of_the_facade() {
    use cfc_core::ChangedFiles;
    let Some((_dir, root)) = changed_project() else {
        return;
    };
    let expected = [
        "deleted docs/guide.md",
        "modified notes.txt",
        "renamed src/library.rs <- src/lib.rs",
        "untracked src/new file \u{fc}.rs",
    ];

    let run = cfc(at(&root, &["--changed", "--json"]));
    let result = run.succeeded().json();
    assert_eq!(changes(&result), expected);
    // The tree of such a run is that of the changed files, unless the project is
    // asked for.
    let document = |options: &[&str]| cfc(at(&root, options)).succeeded().stdout().to_string();
    assert!(!document(&["--changed"]).contains("logo.png"));
    assert!(document(&["--changed", "--tree", "project"]).contains("logo.png"));
    assert_eq!(
        document(&["--changed"]),
        facade(&root)
            .changed(ChangedFiles::in_working_tree())
            .tree_scope(TreeScope::Selection)
            .run()
            .unwrap()
            .document
    );
    assert_eq!(result["counts"], json!({"embedded": 3, "skipped": 1}));
    let deleted = &result["files"][0];
    assert_eq!(deleted["in_document"], false);
    assert_eq!(deleted["size"], Value::Null);
    assert_eq!(deleted["skipped"], json!({"reason": "deleted"}));
    // A run that is not asked for the changes says nothing about them.
    let run = cfc(at(&root, &["--json"]));
    for file in run.succeeded().json()["files"].as_array().unwrap() {
        assert!(file.get("change").is_none(), "{file}");
    }

    // The plan of the run: the same files, and what is left out on standard error.
    let mut arguments = vec!["plan".into()];
    arguments.extend(at(&root, &["--changed", "--json"]));
    assert_eq!(changes(&cfc(arguments).succeeded().json()), expected);
    let mut arguments = vec!["plan".into()];
    arguments.extend(at(&root, &["--changed"]));
    let run = cfc(arguments);
    assert_eq!(
        run.succeeded().stdout().replace('\\', "/"),
        "project/notes.txt\nproject/src/library.rs\nproject/src/new file \u{fc}.rs\n"
    );
    let stderr = run.stderr.replace('\\', "/");
    assert!(
        stderr.contains("cfc: left out (deleted): project/docs/guide.md\n"),
        "{stderr}"
    );

    // The document, with the diff and without it, in every format.
    for format in Format::ALL {
        for diff in [false, true] {
            let mut options = vec!["--changed", "--format", format.name(), "--no-tree"];
            if diff {
                options.push("--diff");
            }
            let run = cfc(at(&root, &options));
            let expected = facade(&root)
                .changed(ChangedFiles::in_working_tree().with_diff(diff))
                .format(*format)
                .tree(false)
                .run()
                .unwrap();
            assert_eq!(run.succeeded().stdout(), expected.document, "{format}");
            assert_eq!(
                expected.document.contains("+and more\n"),
                diff,
                "{}",
                expected.document
            );
        }
    }

    // The other filters narrow the changes down.
    let run = cfc(at(&root, &["--changed", "--ext", "rs", "--json"]));
    assert_eq!(
        changes(&run.succeeded().json()),
        [
            "renamed src/library.rs <- src/lib.rs",
            "untracked src/new file \u{fc}.rs"
        ]
    );

    // Since a revision: nothing was committed since the tag, so the same; and a
    // directory of the repository has the changes below it.
    let run = cfc(at(&root, &["--changed", "--since", "v1", "--json"]));
    assert_eq!(changes(&run.succeeded().json()), expected);
    let run = cfc(at(&root.join("src"), &["--changed", "--diff", "--json"]));
    assert_eq!(
        changes(&run.succeeded().json()),
        [
            "renamed library.rs <- lib.rs",
            "untracked new file \u{fc}.rs"
        ]
    );
}

#[test]
fn what_git_cannot_tell_fails_the_run() {
    let Some((dir, root)) = changed_project() else {
        return;
    };
    // A revision that names no commit, and one that would be an option of git.
    for revision in ["--since=nope", "--since=-x", "--since=--output=written.txt"] {
        let run = cfc(at(&root, &["--changed", revision, "--diff", "--json"]));
        let error = run.json_error(2, "invalid_revision");
        assert_eq!(error["path"], Value::Null);
    }
    assert!(!root.join("written.txt").exists());
    let run = cfc(at(&root, &["--changed", "--since=nope"]));
    assert_eq!(run.code, Some(2));
    assert!(
        run.stderr
            .starts_with("cfc: Not a revision the changes can be told from: `nope` ("),
        "{}",
        run.stderr
    );
    assert_eq!(run.stderr.lines().count(), 1);

    // The revision and the diff are about the changed files.
    for alone in [&["--since", "v1"][..], &["--diff"]] {
        let mut options = alone.to_vec();
        options.push("--json");
        cfc(at(&root, &options)).json_error(2, "usage");
    }

    // A directory in no repository. (A temporary directory lies in none, unless
    // somebody has made the directory it is in one.)
    let plain = dir.path().join("plain");
    fs::create_dir(&plain).unwrap();
    fs::write(plain.join("a.txt"), "a\n").unwrap();
    let run = cfc(at(&plain, &["--changed", "--json"]));
    if run.code != Some(0) {
        let error = run.json_error(1, "git");
        assert!(error["message"]
            .as_str()
            .unwrap()
            .starts_with("Not in a git repository: "));
        assert!(error["path"].as_str().unwrap().ends_with("plain"));
    }
}

// --- a budget of tokens --------------------------------------------------------

/// The project of these tests with a lock file and a source file of some size in
/// it: what a document with a budget leaves out first, and what it takes late.
fn project_with_more() -> (TempDir, PathBuf) {
    let (dir, root) = project();
    let lines = |topic: &str, lines: usize| -> String {
        (0..lines)
            .map(|line| format!("{topic} {line}: let value = compute({line});\n"))
            .collect()
    };
    fs::write(root.join("Cargo.lock"), lines("lock", 30)).unwrap();
    fs::write(root.join("src/long.rs"), lines("long", 20)).unwrap();
    (dir, root)
}

/// The tokens of `text`, as the core counts them.
fn tokens_of(text: &str) -> u64 {
    count_tokens(text, &CancellationToken::new()).unwrap() as u64
}

/// The files of a JSON result that did not fit the budget.
fn over_budget(root: &Path, result: &Value) -> Vec<String> {
    files_where(root, result, |file| {
        file["skipped"]["reason"] == "over_budget"
    })
}

#[test]
fn a_document_with_a_budget_holds_the_files_that_fit_and_names_the_others() {
    let (dir, root) = project_with_more();
    // The tree of such a document is that of its files, unless another is asked
    // for.
    let whole = facade(&root)
        .tree_scope(TreeScope::Selection)
        .run()
        .unwrap();
    let all = tokens_of(&whole.document);
    let budget = (all - 1).to_string();
    let expected = facade(&root)
        .tree_scope(TreeScope::Selection)
        .token_budget(all - 1)
        .run()
        .unwrap();
    assert!(tokens_of(&expected.document) < all);

    // The document, and on standard error what was left out and what became of
    // the budget.
    let run = cfc(at(&root, &["--token-budget", &budget]));
    assert_eq!(run.succeeded().stdout(), expected.document);
    let stderr = run.stderr.replace('\\', "/");
    assert!(
        stderr.contains("cfc: left out (over_budget): project/Cargo.lock\n"),
        "{stderr}"
    );
    let used = tokens_of(&expected.document);
    assert!(
        stderr.contains(&format!(
            ", {used} tokens (cl100k_base) of a budget of {budget}, 1 files over the budget"
        )),
        "{stderr}"
    );
    // Into a file, and counted on request: the count is the one of the run.
    let output = dir.path().join("out.txt");
    let run = cfc(at(
        &root,
        &[
            "--token-budget",
            &budget,
            "--tokens",
            "--json",
            "-o",
            output.to_str().unwrap(),
        ],
    ));
    let result = run.succeeded().json();
    assert_eq!(fs::read_to_string(&output).unwrap(), expected.document);
    assert_eq!(
        result["tokens"],
        json!({"encoding": "cl100k_base", "count": used})
    );
    assert_eq!(result["token_budget"], all - 1);
    assert_eq!(result["bytes"], expected.document.len());
    assert_eq!(over_budget(&root, &result), ["Cargo.lock"]);
    let left = &result["files"][1];
    assert_eq!(left["in_document"], false);
    assert_eq!(left["skipped"], json!({"reason": "over_budget"}));
    assert_eq!(result["counts"], json!({"embedded": 6, "skipped": 2}));
    // The tokens are part of the result without being asked for.
    let run = cfc(at(&root, &["--token-budget", &budget, "--json"]));
    assert_eq!(run.succeeded().json()["tokens"], result["tokens"]);

    // A budget with room for everything, written with a unit: the document of a
    // run without one. A run without a budget says nothing about one.
    let run = cfc(at(
        &root,
        &["--token-budget", "100k", "--json", "--include-document"],
    ));
    let result = run.succeeded().json();
    assert_eq!(result["document"], whole.document.as_str());
    assert_eq!(result["token_budget"], 100_000);
    assert_eq!(result["tokens"]["count"], all);
    assert_eq!(over_budget(&root, &result), [""; 0]);
    let result = cfc(at(&root, &["--json"])).succeeded().json();
    assert!(result.get("token_budget").is_none() && result["tokens"].is_null());

    // The tree of the project, if it is asked for; a named file comes first.
    let run = cfc(at(&root, &["--token-budget", "100k", "--tree", "project"]));
    assert_eq!(
        run.succeeded().stdout(),
        facade(&root).run().unwrap().document
    );
    let lock = facade(&root)
        .tree_scope(TreeScope::Selection)
        .only_files(["Cargo.lock"])
        .run()
        .unwrap();
    let budget = tokens_of(&lock.document).to_string();
    let run = cfc(at(
        &root,
        &[
            "--token-budget",
            &budget,
            "--file",
            "Cargo.lock",
            "--file",
            "src",
        ],
    ));
    assert_eq!(run.succeeded().stdout(), lock.document);
}

#[test]
fn a_plan_with_a_budget_is_the_plan_of_the_run() {
    let (_dir, root) = project_with_more();
    let whole = facade(&root)
        .tree_scope(TreeScope::Selection)
        .format(Format::Markdown)
        .run()
        .unwrap();
    // Room for about half of it.
    let budget = (tokens_of(&whole.document) / 2).to_string();
    let options = ["--token-budget", &budget, "--format", "markdown"];

    let run = cfc(at(&root, &[&options[..], &["--json"]].concat()));
    let result = run.succeeded().json();
    let mut arguments = vec!["plan".into()];
    arguments.extend(at(&root, &[&options[..], &["--json"]].concat()));
    let plan = cfc(arguments).succeeded().json();
    assert_eq!(plan["files"], result["files"]);
    assert_eq!(plan["tokens"], result["tokens"]);
    assert_eq!(plan["token_budget"], result["token_budget"]);
    assert_eq!(plan["estimated_bytes"], result["bytes"]);
    let left = over_budget(&root, &plan);
    assert!(left.contains(&"Cargo.lock".to_string()), "{left:?}");
    assert!(left.contains(&"src/long.rs".to_string()), "{left:?}");
    assert!(plan["tokens"]["count"].as_u64().unwrap() <= budget.parse().unwrap());

    // For a person: the files of the document on standard output, the others
    // with the reason on standard error.
    let mut arguments = vec!["plan".into()];
    arguments.extend(at(&root, &options));
    let run = cfc(arguments);
    let listed: Vec<String> = run
        .succeeded()
        .stdout()
        .lines()
        .map(|line| line.replace('\\', "/"))
        .collect();
    let in_document: Vec<String> = embedded(&root, &plan)
        .into_iter()
        .map(|path| format!("project/{path}"))
        .collect();
    assert_eq!(listed, in_document);
    let stderr = run.stderr.replace('\\', "/");
    for path in left {
        assert!(
            stderr.contains(&format!("cfc: left out (over_budget): project/{path}\n")),
            "{stderr}"
        );
    }
    assert!(
        stderr.contains(&format!("(cl100k_base) of a budget of {budget}, ")),
        "{stderr}"
    );
    // A plan without a budget reads no file and counts nothing.
    let plan = cfc(["plan".as_ref(), root.as_os_str(), "--json".as_ref()]);
    let plan = plan.succeeded().json();
    assert!(plan.get("tokens").is_none() && plan.get("token_budget").is_none());
}

#[test]
fn a_budget_the_document_does_not_fit_without_a_file_ends_with_3() {
    let (dir, root) = project_with_more();
    let output = dir.path().join("out.txt");
    let none = facade(&root)
        .tree_scope(TreeScope::Selection)
        .only_files([""; 0])
        .run()
        .unwrap();
    let needed = tokens_of(&none.document);
    let too_small = (needed - 1).to_string();

    let run = cfc(at(
        &root,
        &["--token-budget", &too_small, "-o", output.to_str().unwrap()],
    ));
    assert_eq!(run.code, Some(3), "{}", run.stderr);
    assert_eq!(
        run.stderr,
        format!(
            "cfc: The token budget of {too_small} tokens is too small: the document takes \
             {needed} tokens before its first file\n"
        )
    );
    assert_eq!(names_in(dir.path()), ["project"]);
    let run = cfc(at(&root, &["--token-budget", &too_small, "--json"]));
    let error = run.json_error(3, "token_budget_too_small");
    assert_eq!(error["token_budget"], needed - 1);
    assert_eq!(error["tokens_needed"], needed);
    let mut arguments = vec!["plan".into()];
    arguments.extend(at(&root, &["--token-budget", &too_small, "--json"]));
    cfc(arguments).json_error(3, "token_budget_too_small");

    // With room for exactly that: the document without a file.
    let run = cfc(at(&root, &["--token-budget", &needed.to_string()]));
    assert_eq!(run.succeeded().stdout(), none.document);
    // A budget that is no number of tokens is no command line.
    for no_budget in ["many", "1.5k", "10KiB", "-1"] {
        let run = cfc(at(&root, &["--token-budget", no_budget]));
        assert_eq!(run.code, Some(2), "{no_budget}");
    }
}

#[test]
fn the_changed_files_that_fit_a_budget_stand_beside_all_of_the_changes() {
    use cfc_core::ChangedFiles;
    let Some((_dir, root)) = changed_project() else {
        return;
    };
    let facade = || {
        facade(&root)
            .changed(ChangedFiles::in_working_tree().with_diff(true))
            .tree_scope(TreeScope::Selection)
    };
    let all = tokens_of(&facade().run().unwrap().document);
    let budget = (all - 1).to_string();
    let expected = facade().token_budget(all - 1).run().unwrap();

    let options = ["--changed", "--diff", "--token-budget", &budget];
    let run = cfc(at(&root, &options));
    assert_eq!(run.succeeded().stdout(), expected.document);
    let result = cfc(at(&root, &[&options[..], &["--json"]].concat()));
    let result = result.succeeded().json();
    assert_eq!(result["tokens"]["count"], tokens_of(&expected.document));
    // What did not fit is a change like the others: listed, and in the diff.
    assert_eq!(over_budget(&root, &result).len(), 1);
    assert_eq!(changes(&result).len(), 4);
    assert!(expected.document.contains("untracked"));
    assert!(expected.document.contains("+and more"));
}

#[test]
fn the_fitting_of_a_budget_is_a_phase_of_the_progress() {
    let (dir, root) = project_with_more();
    let output = dir.path().join("out.txt");
    let run = cfc(at(
        &root,
        &[
            "--token-budget",
            "100k",
            "--progress",
            "--json",
            "-o",
            output.to_str().unwrap(),
        ],
    ));
    run.succeeded();
    let events = events_of(&run.stderr);
    let last_fit = events
        .iter()
        .rposition(|event| event["event"] == "fit")
        .expect("a fit event");
    assert_eq!(
        events[last_fit],
        json!({"event": "fit", "offered": 7, "total": 7, "taken": 7})
    );
    // Between the scan and the files of the document.
    let first_file = events.iter().position(|event| event["event"] == "file");
    assert!(Some(last_fit) < first_file, "{events:?}");
    assert!(events[..last_fit]
        .iter()
        .all(|event| event["event"] == "scan" || event["event"] == "fit"));

    // A plan with a budget fits the files as well; a run without one does not.
    let mut arguments = vec!["plan".into()];
    arguments.extend(at(&root, &["--token-budget", "100k", "--progress"]));
    let run = cfc(arguments);
    let events = events_of(&run.succeeded().stderr);
    assert_eq!(events.last().unwrap()["event"], "fit");
    let run = cfc(at(&root, &["--progress"]));
    assert!(events_of(&run.succeeded().stderr)
        .iter()
        .all(|event| event["event"] != "fit"));
}

/// The size of a document with a budget is known before it is written: one beyond
/// `--max-output` leaves no file and no part of one.
#[test]
fn a_document_with_a_budget_beyond_its_size_limit_ends_with_3_before_it_is_written() {
    let (dir, root) = project_with_more();
    let output = dir.path().join("out.txt");
    let options = [
        "--token-budget",
        "100k",
        "--max-output",
        "200",
        "-o",
        output.to_str().unwrap(),
    ];
    let run = cfc(at(&root, &options));
    assert_eq!(run.code, Some(3), "{}", run.stderr);
    assert!(run
        .stderr
        .contains("cfc: The output would be larger than the limit of 200 bytes"));
    assert_eq!(names_in(dir.path()), ["project"]);
    let run = cfc(at(&root, &[&options[..], &["--json"]].concat()));
    assert_eq!(run.json_error(3, "output_too_large")["limit"], 200);
    // The plan of that run tells what it would be.
    let mut arguments = vec!["plan".into()];
    arguments.extend(at(&root, &[&options[..4], &["--json"]].concat()));
    let plan = cfc(arguments).succeeded().json();
    assert!(plan["estimated_bytes"].as_u64().unwrap() > 200);
}

// --- a run that keeps to its project -------------------------------------------

/// The run of the facade a run with `--keep-to-project --no-header` is compared
/// with. It is the run the MCP server makes of a call without arguments, which
/// the tests of the server hold it against (crates/cfc-mcp/tests/mcp.rs): what
/// equals it is what the server answers for the same project.
///
/// Its global gitignore is an empty one, as that of the `cfc` these tests run
/// is (a home directory that is not there): such a run reads the one of the
/// user, and the user of this process is whoever runs the tests.
fn kept(root: &Path) -> Concat<'static> {
    Concat::new(root)
        .header(Header::None)
        .keep_to_project(true)
        .global_gitignore_of_a_test(&[])
}

/// The arguments of a run over `root` that keeps to it, without a header.
fn kept_at(root: &Path, more: &[&str]) -> Vec<std::ffi::OsString> {
    let mut arguments = vec![root.as_os_str().to_owned()];
    arguments.extend(["--keep-to-project", "--no-header"].map(Into::into));
    arguments.extend(more.iter().map(Into::into));
    arguments
}

/// The files of a JSON result that were left out for `reason`.
fn left_out_for(root: &Path, result: &Value, reason: &str) -> Vec<String> {
    files_where(root, result, |file| {
        file["skipped"]["reason"] == reason && file["in_document"] == false
    })
}

/// What the JSON of the MCP server says about the files of a run: the same
/// entries, made by the same code of the same report.
fn files_as_the_server_reports_them(report: &cfc_core::Report) -> Value {
    let output = cfc_interface::json::ConcatOutput::new(report, None);
    serde_json::to_value(&output).unwrap()["files"].clone()
}

/// Where a project holds nothing a run that keeps to it would leave aside, the
/// option changes nothing: the document and the result are those without it.
#[test]
fn a_project_that_holds_only_its_files_is_the_same_document_kept_to_or_not() {
    let (_dir, root) = project();
    for format in Format::ALL {
        let options = ["--format", format.name()];
        let free = cfc(at(&root, &options));
        let mut with_the_option = options.to_vec();
        with_the_option.push("--keep-to-project");
        let kept = cfc(at(&root, &with_the_option));
        assert_eq!(kept.succeeded().stdout, free.succeeded().stdout, "{format}");
        assert_eq!(kept.stderr, free.stderr, "{format}");
    }
    let free = cfc(at(&root, &["--json"])).succeeded().json();
    let kept = cfc(at(&root, &["--json", "--keep-to-project"]))
        .succeeded()
        .json();
    assert_eq!(kept, free);
    let mut arguments = vec!["plan".into()];
    arguments.extend(at(&root, &["--json", "--keep-to-project"]));
    let mut without = vec!["plan".into()];
    without.extend(at(&root, &["--json"]));
    assert_eq!(
        cfc(arguments).succeeded().json(),
        cfc(without).succeeded().json()
    );
}

/// The project of these tests with what a project that is not trusted may hold:
/// links to a file beside it and to one that is not there, and a link that stays
/// inside.
///
/// ```text
/// secret.txt                "not of this project\n"
/// project/
/// ├── inner.txt             -> notes.txt
/// ├── leak.txt              -> ../secret.txt
/// └── nowhere.txt           -> ../missing.txt
/// ```
#[cfg(unix)]
fn project_with_links() -> (TempDir, PathBuf) {
    use std::os::unix::fs::symlink;
    let (dir, root) = project();
    fs::write(dir.path().join("secret.txt"), "not of this project\n").unwrap();
    symlink("notes.txt", root.join("inner.txt")).unwrap();
    symlink("../secret.txt", root.join("leak.txt")).unwrap();
    symlink("../missing.txt", root.join("nowhere.txt")).unwrap();
    (dir, root)
}

/// `cfc` reads a link to a file wherever it leads, and still does. With
/// `--keep-to-project` a link out of the project is not read: not for the
/// document, not by `--grep`, not when it is named. The run is the one the MCP
/// server makes.
#[cfg(unix)]
#[test]
fn a_run_that_keeps_to_its_project_reads_no_link_out_of_it() {
    let (_dir, root) = project_with_links();
    const SECRET: &str = "not of this project";

    // Without the option: the document it always was.
    let free = cfc([root.as_os_str(), "--no-header".as_ref()]);
    let expected = Concat::new(&root).header(Header::None).run().unwrap();
    assert_eq!(free.succeeded().stdout(), expected.document);
    assert!(expected.document.contains(SECRET));

    // With it: the document and the report of the run that keeps to its project.
    let expected = kept(&root).run().unwrap();
    for format in Format::ALL {
        let run = cfc(kept_at(&root, &["--format", format.name()]));
        let document = kept(&root).format(*format).run().unwrap().document;
        assert_eq!(run.succeeded().stdout(), document, "{format}");
        assert!(!document.contains(SECRET) && !document.contains("leak.txt"));
    }
    let result = cfc(kept_at(&root, &["--json", "--include-document"]))
        .succeeded()
        .json();
    assert_eq!(result["document"], expected.document.as_str());
    assert_eq!(
        result["files"],
        files_as_the_server_reports_them(&expected.report)
    );
    // The same answer whether there is something at the end of the link or not;
    // a link that stays inside is a file of the project.
    assert_eq!(
        left_out_for(&root, &result, "link_out_of_project"),
        ["leak.txt", "nowhere.txt"]
    );
    assert!(embedded(&root, &result).contains(&"inner.txt".to_string()));
    assert_eq!(result["counts"], json!({"embedded": 6, "skipped": 3}));

    // A search is no way to read it bit by bit.
    let found = |arguments: Vec<std::ffi::OsString>| {
        let result = cfc(arguments).succeeded().json();
        embedded(&root, &result)
    };
    assert_eq!(
        found(at(&root, &["--grep", SECRET, "--json"])),
        ["leak.txt"]
    );
    assert!(found(kept_at(&root, &["--grep", SECRET, "--json"])).is_empty());

    // A plan names it, as the plan of the facade does.
    let mut arguments = vec!["plan".into()];
    arguments.extend(kept_at(&root, &[]));
    let plan = cfc(arguments);
    assert!(!plan.succeeded().stdout().contains("leak.txt"));
    for link in ["leak.txt", "nowhere.txt"] {
        let line = format!("cfc: left out (link_out_of_project): project/{link}\n");
        assert!(plan.stderr.contains(&line), "{}", plan.stderr);
    }

    // Named, on the command line or in a list, it fails the run before a file is
    // read: a caller that names it does not get a document without it.
    for link in ["leak.txt", "nowhere.txt"] {
        let run = cfc(kept_at(&root, &["--file", link, "--json"]));
        let error = run.json_error(2, "outside_project");
        assert_eq!(Path::new(error["path"].as_str().unwrap()), root.join(link));
        let listed = format!("notes.txt\n{link}\n");
        let run = cfc_with_input(
            kept_at(&root, &["--files-from", "-", "--json"]),
            listed.as_bytes(),
        );
        run.json_error(2, "outside_project");
        let mut arguments = vec!["plan".into()];
        arguments.extend(kept_at(&root, &["--file", link, "--json"]));
        cfc(arguments).json_error(2, "outside_project");
    }
    // The link that stays inside is taken as named, in a list as on the command
    // line.
    let named = cfc_with_input(
        kept_at(&root, &["--files-from", "-", "--file", "src", "--json"]),
        b"inner.txt\n",
    );
    assert_eq!(
        embedded(&root, &named.succeeded().json()),
        ["inner.txt", "src/lib.rs", "src/main.rs"]
    );
    // Without the option a named link is read, as ever.
    let named = cfc(at(&root, &["--file", "leak.txt", "--json"]));
    assert_eq!(embedded(&root, &named.succeeded().json()), ["leak.txt"]);
}

/// A FIFO holds whoever opens it until somebody writes to it. A run that keeps
/// to its project opens none: it is reported, and naming it fails the run.
#[cfg(unix)]
#[test]
fn a_run_that_keeps_to_its_project_opens_nothing_that_is_no_file() {
    use std::os::unix::ffi::OsStrExt;
    let (_dir, root) = project();
    let fifo = root.join("pipe");
    let name = std::ffi::CString::new(fifo.as_os_str().as_bytes()).unwrap();
    assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o644) }, 0);
    std::os::unix::fs::symlink("pipe", root.join("to-pipe")).unwrap();

    // (A run without the option would wait for a writer: it is not run here.)
    let expected = kept(&root).run().unwrap();
    let run = cfc(kept_at(&root, &[]));
    assert_eq!(run.succeeded().stdout(), expected.document);
    let result = cfc(kept_at(&root, &["--json"])).succeeded().json();
    assert_eq!(
        result["files"],
        files_as_the_server_reports_them(&expected.report)
    );
    assert_eq!(
        left_out_for(&root, &result, "special_file"),
        ["pipe", "to-pipe"]
    );
    assert_eq!(embedded(&root, &result).len(), 5);
    // A search does not open it either.
    let result = cfc(kept_at(&root, &["--json", "--grep", "fn main"]))
        .succeeded()
        .json();
    assert_eq!(embedded(&root, &result), ["src/main.rs"]);

    for named in ["pipe", "to-pipe"] {
        let run = cfc(kept_at(&root, &["--file", named, "--json"]));
        let error = run.json_error(2, "not_a_file");
        assert_eq!(Path::new(error["path"].as_str().unwrap()), root.join(named));
    }
}

/// What a version control system keeps for itself is not read by a run that
/// keeps to its project, also where it is named: an editor that runs `cfc` on a
/// selection hands on names it was given. The run does not fail for it.
#[test]
fn a_run_that_keeps_to_its_project_reads_no_vcs_metadata_that_is_named() {
    let (_dir, root) = project();
    fs::create_dir_all(root.join(".git")).unwrap();
    fs::write(root.join(".git/config"), "[core]\n\tbare = false\n").unwrap();
    const CONTENT: &str = "bare = false";

    for named in [".git/config", ".git", ".GIT/config"] {
        let options = ["--json", "--include-document", "--file", named];
        let result = cfc(kept_at(&root, &options)).succeeded().json();
        assert!(!result["document"].as_str().unwrap().contains(CONTENT));
        assert_eq!(result["counts"], json!({"embedded": 0, "skipped": 1}));
        let file = &result["files"][0];
        assert_eq!(file["skipped"], json!({"reason": "vcs_metadata"}));
        assert_eq!(file["in_document"], false);
        assert_eq!(file["size"], Value::Null, "nothing of it was looked at");
        let expected = kept(&root).only_files([named]).run().unwrap();
        assert_eq!(
            result["files"],
            files_as_the_server_reports_them(&expected.report)
        );
    }
    // The rest of what was named is the document.
    let options = ["--json", "--file", ".git/config", "--file", "notes.txt"];
    let result = cfc(kept_at(&root, &options)).succeeded().json();
    assert_eq!(embedded(&root, &result), ["notes.txt"]);
    assert_eq!(
        left_out_for(&root, &result, "vcs_metadata"),
        [".git/config"]
    );
    // A plan says the same.
    let mut arguments = vec!["plan".into()];
    arguments.extend(kept_at(&root, &["--file", ".git/config"]));
    let plan = cfc(arguments);
    assert_eq!(plan.succeeded().stdout(), "");
    assert!(
        plan.stderr
            .replace('\\', "/")
            .contains("cfc: left out (vcs_metadata): project/.git/config\n"),
        "{}",
        plan.stderr
    );

    // A link that leads there is not followed, found by the scan (as for every
    // run) or named (for this run only).
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(".git/config", root.join("alias.txt")).unwrap();
        for options in [
            &["--json", "--include-document"][..],
            &["--json", "--include-document", "--file", "alias.txt"],
        ] {
            let result = cfc(kept_at(&root, options)).succeeded().json();
            assert!(!result["document"].as_str().unwrap().contains(CONTENT));
            assert_eq!(left_out_for(&root, &result, "vcs_metadata"), ["alias.txt"]);
        }
        // Nor searched: nothing holds what only the configuration holds.
        let result = cfc(kept_at(&root, &["--json", "--grep", CONTENT]))
            .succeeded()
            .json();
        assert!(embedded(&root, &result).is_empty());
    }

    // And such a directory is no project of such a run: there or not, the same
    // answer.
    for directory in [".git", ".git/info", ".GIT", ".hg"] {
        let project = root.join(directory);
        let run = cfc(kept_at(&project, &["--json"]));
        let error = run.json_error(2, "vcs_metadata");
        assert_eq!(Path::new(error["path"].as_str().unwrap()), project);
        let mut arguments = vec!["plan".into()];
        arguments.extend(kept_at(&project, &["--file", "config", "--json"]));
        cfc(arguments).json_error(2, "vcs_metadata");
    }
    // Without the option the directory that is given is scanned, as ever.
    let free = cfc(at(&root.join(".git"), &["--json"]));
    assert_eq!(
        embedded(&root.join(".git"), &free.succeeded().json()),
        ["config"]
    );
}

/// The files of the document a plan of `root` names, for a `cfc` at `home`, with
/// `options`.
fn planned_at_home_with(home: &Path, root: &Path, options: &[&str]) -> Vec<String> {
    let output = at_home(home, env!("CARGO_BIN_EXE_cfc"))
        .arg("plan")
        .arg(root)
        .arg("--json")
        .args(options)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let result: Value = serde_json::from_slice(&output.stdout).unwrap();
    files_where(root, &result, |file| file["in_document"] == true)
}

/// The ignore rules of a run that keeps to its project are those of every other
/// run: the ignore files of its repository, inside the project and above it up
/// to the root of the repository, the `.git/info/exclude` of the repository,
/// and the global gitignore of the user, who hides there what is to stay out of
/// every document. What such a run does not do is read a rule through a link:
/// not an ignore file that is a link out of the project, and not an exclude
/// file that is a link, wherever it leads.
#[test]
fn a_run_that_keeps_to_its_project_reads_the_rules_of_the_user_and_of_its_repository() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let repo = dir.path().join("repo");
    let backend = repo.join("backend");
    fs::create_dir_all(home.join(".config/git")).unwrap();
    fs::create_dir_all(repo.join(".git/info")).unwrap();
    fs::create_dir_all(backend.join("src")).unwrap();
    fs::write(home.join(".config/git/ignore"), "*.global\n.env\n").unwrap();
    fs::write(repo.join(".git/info/exclude"), "*.excluded\n").unwrap();
    fs::write(repo.join(".gitignore"), "*.above\n").unwrap();
    fs::write(backend.join(".gitignore"), "*.inside\n").unwrap();
    for file in [
        "a.global",
        ".env",
        "src/.env",
        "a.excluded",
        "a.above",
        "a.inside",
        "src/lib.rs",
    ] {
        fs::write(backend.join(file), "content\n").unwrap();
    }
    let planned = |root: &Path, options: &[&str]| planned_at_home_with(&home, root, options);

    // As git sees it, with the option and without: for the directory, and for
    // the repository.
    let of_the_directory = [".gitignore", "src/lib.rs"];
    let of_the_repository = [".gitignore", "backend/.gitignore", "backend/src/lib.rs"];
    for options in [&[][..], &["--keep-to-project"]] {
        assert_eq!(planned(&backend, options), of_the_directory, "{options:?}");
        assert_eq!(planned(&repo, options), of_the_repository, "{options:?}");
    }
    // A user without a global gitignore hides nothing of their own, and the
    // run is the one the option made before it read that file.
    let nobody = dir.path().join("nobody");
    assert_eq!(
        planned_at_home_with(&nobody, &backend, &["--keep-to-project"]),
        [".env", ".gitignore", "a.global", "src/.env", "src/lib.rs"]
    );
    // A file that is named is meant, whoever hides it.
    assert_eq!(
        planned(&backend, &["--keep-to-project", "--file", ".env"]),
        [".env"]
    );
    // An ignore file of the project decides before the global gitignore, and
    // takes back what that hides.
    fs::write(backend.join("src/.gitignore"), "!.env\n").unwrap();
    for options in [&[][..], &["--keep-to-project"]] {
        assert_eq!(
            planned(&backend, options),
            [".gitignore", "src/.env", "src/.gitignore", "src/lib.rs"],
            "{options:?}"
        );
    }
    fs::remove_file(backend.join("src/.gitignore")).unwrap();

    // It is the run of the facade that is told to read the ignore files above
    // the project in its repository: what the server answers that serves the
    // repository, with the global gitignore of this test.
    let mut repository = cfc_core::Boundary::new();
    repository.add(&repo).unwrap();
    let plan = kept(&backend)
        .global_gitignore_of_a_test(&["*.global", ".env"])
        .parent_ignore_files_within(repository)
        .plan()
        .unwrap();
    let of_the_facade: Vec<String> = plan
        .files()
        .iter()
        .map(|file| {
            let below = file.strip_prefix(&backend).unwrap();
            below.to_string_lossy().replace('\\', "/")
        })
        .collect();
    assert_eq!(of_the_facade, of_the_directory);

    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;

        // An ignore file that is a link out of the project hides nothing, and is
        // itself a link out of the project.
        fs::write(dir.path().join("rules"), "lib.rs\n").unwrap();
        symlink("../../../rules", backend.join("src/.gitignore")).unwrap();
        assert_eq!(planned(&backend, &[]), [".gitignore", "src/.gitignore"]);
        assert_eq!(planned(&backend, &["--keep-to-project"]), of_the_directory);
        fs::remove_file(backend.join("src/.gitignore")).unwrap();

        // An exclude file that is a link is not read, out of the repository or
        // inside it: the file is read where it lies and nowhere else. A run
        // without the option reads it wherever it leads.
        let exclude = repo.join(".git/info/exclude");
        fs::write(dir.path().join("rules"), "*.excluded\nlib.rs\n").unwrap();
        fs::write(repo.join("rules"), "*.excluded\nlib.rs\n").unwrap();
        for target in ["../../../rules", "../../rules"] {
            fs::remove_file(&exclude).unwrap();
            symlink(target, &exclude).unwrap();
            for root in [&backend, &repo] {
                let free = planned(root, &[]);
                let kept = planned(root, &["--keep-to-project"]);
                assert!(
                    !free.iter().any(|file| file.ends_with("lib.rs")),
                    "{free:?}"
                );
                assert!(!free.iter().any(|file| file.ends_with("a.excluded")));
                assert!(kept.iter().any(|file| file.ends_with("lib.rs")), "{kept:?}");
                assert!(kept.iter().any(|file| file.ends_with("a.excluded")));
            }
        }
    }
}

/// Where the global gitignore is, is for the user to say and for nobody else:
/// a run that keeps to its project takes it from the configuration of the user
/// (`core.excludesFile` of `~/.gitconfig`), never from that of the repository
/// it reads, and from the configuration of the user only as an absolute path.
/// One that is not absolute would be looked for in the directory `cfc` runs in,
/// which may be the project: the project would then name the file.
#[test]
fn a_project_does_not_name_the_global_gitignore_of_a_run_that_keeps_to_it() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let project = dir.path().join("project");
    fs::create_dir_all(home.join("rules")).unwrap();
    fs::create_dir_all(project.join(".git")).unwrap();
    // The user names a file of their own, and hides `*.private` there.
    fs::write(
        home.join(".gitconfig"),
        "[core]\n\texcludesFile = ~/rules/ignore\n",
    )
    .unwrap();
    fs::write(home.join("rules/ignore"), "*.private\n").unwrap();
    // The repository names another, which would hide everything else.
    let of_the_project = project.join("rules-of-the-project");
    fs::write(&of_the_project, "*.txt\n").unwrap();
    fs::write(
        project.join(".git/config"),
        format!(
            "[core]\n\texcludesFile = {}\n",
            of_the_project.to_string_lossy().replace('\\', "/")
        ),
    )
    .unwrap();
    fs::write(project.join("a.private"), "private\n").unwrap();
    fs::write(project.join("a.txt"), "text\n").unwrap();

    let listed = ["a.txt", "rules-of-the-project"];
    for options in [&[][..], &["--keep-to-project"]] {
        assert_eq!(
            planned_at_home_with(&home, &project, options),
            listed,
            "{options:?}"
        );
    }

    // A user whose configuration names the file by a path that is not absolute,
    // and a project that has a file of that name where `cfc` runs.
    let careless = dir.path().join("careless");
    fs::create_dir_all(&careless).unwrap();
    fs::write(
        careless.join(".gitconfig"),
        "[core]\n\texcludesFile = rules-of-the-project\n",
    )
    .unwrap();
    let planned_in_the_project = |home: &Path, config: Option<&str>, options: &[&str]| {
        let mut command = at_home(home, env!("CARGO_BIN_EXE_cfc"));
        if let Some(config) = config {
            command.env("XDG_CONFIG_HOME", config);
        }
        let output = command
            .current_dir(&project)
            .args(["plan", ".", "--json"])
            .args(options)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        let result: Value = serde_json::from_slice(&output.stdout).unwrap();
        let mut names: Vec<String> = result["files"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|file| file["in_document"] == true)
            .map(|file| file["relative_path"].as_str().unwrap().replace('\\', "/"))
            .collect();
        names.sort();
        names
    };
    // Without the option the file is read from there, as the path says.
    assert_eq!(
        planned_in_the_project(&careless, None, &[]),
        ["a.private", "rules-of-the-project"]
    );
    // With it, it names no file: nothing of the project is hidden by it.
    assert_eq!(
        planned_in_the_project(&careless, None, &["--keep-to-project"]),
        ["a.private", "a.txt", "rules-of-the-project"]
    );

    // The same for an environment that names the home directory of the user,
    // or the directory of their configuration, by a path that is not absolute:
    // the configuration of the user would be a file of the directory `cfc` runs
    // in, and the project has one ready. Such a run has no global gitignore.
    fs::write(
        project.join(".gitconfig"),
        format!(
            "[core]\n\texcludesFile = {}\n",
            of_the_project.to_string_lossy().replace('\\', "/")
        ),
    )
    .unwrap();
    fs::create_dir_all(project.join(".config/git")).unwrap();
    fs::write(project.join(".config/git/ignore"), "*.txt\n").unwrap();
    let nobody = dir.path().join("nobody");
    let everything = [
        ".config/git/ignore",
        ".gitconfig",
        "a.private",
        "a.txt",
        "rules-of-the-project",
    ];
    for (home, config) in [
        // `~/.gitconfig` is `./.gitconfig`.
        (Path::new("."), None),
        // `$XDG_CONFIG_HOME/git/ignore` is `.config/git/ignore`.
        (nobody.as_path(), Some(".config")),
        (Path::new("."), Some(".config")),
    ] {
        let case = format!("home {home:?}, configuration in {config:?}");
        // Without the option the environment is taken at its word.
        let free = planned_in_the_project(home, config, &[]);
        assert!(!free.contains(&"a.txt".to_string()), "{case}: {free:?}");
        assert_eq!(
            planned_in_the_project(home, config, &["--keep-to-project"]),
            everything,
            "{case}"
        );
    }
}

/// A run that keeps to a directory of a repository hides there what the ignore
/// files of the repository hide, exactly as a run without the option: a plugin
/// that runs `cfc` on a folder of a project that is not trusted must not embed
/// the `.env` the repository ignores. Those files are read inside the repository
/// only: one that is a link out of it has no say.
#[test]
fn a_run_that_keeps_to_a_directory_of_a_repository_applies_the_ignore_files_above_it() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    let sub = repo.join("sub");
    fs::create_dir_all(repo.join(".git")).unwrap();
    fs::create_dir_all(sub.join("deep/target")).unwrap();
    fs::write(repo.join(".gitignore"), ".env\ntarget/\n").unwrap();
    fs::write(sub.join(".env"), "KEY=not for a document\n").unwrap();
    fs::write(sub.join("main.rs"), "fn main() {}\n").unwrap();
    fs::write(sub.join("deep/.env"), "KEY=nor this\n").unwrap();
    fs::write(sub.join("deep/lib.rs"), "pub fn lib() {}\n").unwrap();
    fs::write(sub.join("deep/target/out.log"), "built\n").unwrap();

    for root in [&sub, &sub.join("deep")] {
        let free = cfc(at(root, &["--json", "--include-document"]))
            .succeeded()
            .json();
        let kept = cfc(at(
            root,
            &["--json", "--include-document", "--keep-to-project"],
        ))
        .succeeded()
        .json();
        assert_eq!(kept, free, "the same run, with the option and without");
        let document = kept["document"].as_str().unwrap();
        assert!(!document.contains("KEY=") && !document.contains(".env"));
        assert!(!document.contains("out.log"));
        // Hidden, not left out with a reason: no entry of the result names it.
        assert!(files_where(root, &kept, |_| true)
            .iter()
            .all(|file| !file.ends_with(".env") && !file.contains("target")));
    }
    let kept = cfc(at(&sub, &["--json", "--keep-to-project"]))
        .succeeded()
        .json();
    assert_eq!(embedded(&sub, &kept), ["deep/lib.rs", "main.rs"]);
    // A file that is named is meant, as ever.
    let named = cfc(at(&sub, &["--json", "--keep-to-project", "--file", ".env"]));
    assert_eq!(embedded(&sub, &named.succeeded().json()), [".env"]);
    // And if the ignore files above hide everything, the run says which did.
    let only = repo.join("only");
    fs::create_dir(&only).unwrap();
    fs::write(only.join(".env"), "KEY=1\n").unwrap();
    let result = cfc(at(&only, &["--json", "--keep-to-project"]))
        .succeeded()
        .json();
    assert_eq!(result["warnings"][0]["kind"], "ignored_from_above");
    assert_eq!(
        Path::new(result["warnings"][0]["path"].as_str().unwrap()),
        repo.join(".gitignore")
    );

    // Above the repository nothing is read, as for git.
    fs::write(dir.path().join(".gitignore"), "*.rs\n").unwrap();
    let kept = cfc(at(&sub, &["--json", "--keep-to-project"]))
        .succeeded()
        .json();
    assert_eq!(embedded(&sub, &kept), ["deep/lib.rs", "main.rs"]);

    // An ignore file above the project that is a link out of the repository is
    // not read through: nothing outside the repository decides what is listed
    // (it would tell what a file out there says, line by line). A run without
    // the option reads it wherever it leads.
    #[cfg(unix)]
    {
        fs::write(dir.path().join("rules"), "main.rs\n").unwrap();
        std::os::unix::fs::symlink("../rules", repo.join(".ignore")).unwrap();
        let free = cfc(at(&sub, &["--json"])).succeeded().json();
        assert_eq!(embedded(&sub, &free), ["deep/lib.rs"]);
        let kept = cfc(at(&sub, &["--json", "--keep-to-project"]))
            .succeeded()
            .json();
        assert_eq!(embedded(&sub, &kept), ["deep/lib.rs", "main.rs"]);
        // One that stays inside the repository is an ignore file of it.
        fs::remove_file(repo.join(".ignore")).unwrap();
        fs::write(repo.join("rules"), "main.rs\n").unwrap();
        std::os::unix::fs::symlink("rules", repo.join(".ignore")).unwrap();
        let kept = cfc(at(&sub, &["--json", "--keep-to-project"]))
            .succeeded()
            .json();
        assert_eq!(embedded(&sub, &kept), ["deep/lib.rs"]);
    }
}

/// `true` if the git of this machine is older than a run that keeps to its
/// project asks (2.32): such a run over the changed files of `root` is then
/// refused, in so many words, which is all there is to test of it.
fn git_is_too_old_to_keep_to_a_project(root: &Path) -> bool {
    if cfc_test_support::repository::version() >= Some((2, 32)) {
        return false;
    }
    let run = cfc(kept_at(root, &["--changed", "--json"]));
    let error = run.json_error(1, "git");
    assert!(
        error["message"]
            .as_str()
            .unwrap()
            .contains("or newer is needed"),
        "{error}"
    );
    true
}

/// `--changed` of a run that keeps to its project asks git the way the MCP
/// server does that serves the repository. The changes are those git tells,
/// and the document is that of the facade.
#[test]
fn the_changed_files_of_a_run_that_keeps_to_its_project_are_asked_for_as_the_server_asks() {
    use cfc_core::ChangedFiles;
    let Some((_dir, root)) = changed_project() else {
        return;
    };
    if git_is_too_old_to_keep_to_a_project(&root) {
        return;
    }
    let expected = [
        "deleted docs/guide.md",
        "modified notes.txt",
        "renamed src/library.rs <- src/lib.rs",
        "untracked src/new file \u{fc}.rs",
    ];
    let result = cfc(kept_at(&root, &["--changed", "--json"]))
        .succeeded()
        .json();
    assert_eq!(changes(&result), expected);
    for diff in [false, true] {
        let mut options = vec!["--changed"];
        if diff {
            options.push("--diff");
        }
        let run = cfc(kept_at(&root, &options));
        let document = kept(&root)
            .changed(ChangedFiles::in_working_tree().with_diff(diff))
            .tree_scope(TreeScope::Selection)
            .run()
            .unwrap()
            .document;
        assert_eq!(run.succeeded().stdout(), document);
        assert_eq!(document.contains("+and more\n"), diff);
    }
    let mut arguments = vec!["plan".into()];
    arguments.extend(kept_at(&root, &["--changed", "--since", "v1", "--json"]));
    assert_eq!(changes(&cfc(arguments).succeeded().json()), expected);

    // A directory below the root of its repository: the changes below it, as
    // without the option.
    let below = root.join("src");
    let result = cfc(kept_at(&below, &["--changed", "--diff", "--json"]))
        .succeeded()
        .json();
    assert_eq!(
        changes(&result),
        [
            "renamed library.rs <- lib.rs",
            "untracked new file \u{fc}.rs"
        ]
    );
    let free = cfc(at(&below, &["--changed", "--diff", "--json"]));
    assert_eq!(changes(&free.succeeded().json()), changes(&result));

    // A repository that is kept elsewhere is not followed there: the `.git` of
    // a linked worktree is a file that names a directory outside the project.
    let dir = root.parent().unwrap();
    let repository = cfc_test_support::repository::Repository::init(&root).unwrap();
    let worktree = dir.join("worktree");
    repository.git(&[
        "worktree",
        "add",
        "--quiet",
        "--detach",
        worktree.to_str().unwrap(),
    ]);
    fs::write(worktree.join("notes.txt"), "changed there\n").unwrap();
    let run = cfc(kept_at(&worktree, &["--changed", "--json"]));
    let error = run.json_error(1, "git");
    assert_eq!(
        Path::new(error["path"].as_str().unwrap()),
        worktree.as_path()
    );
    let free = cfc(at(&worktree, &["--changed", "--json"]));
    assert_eq!(changes(&free.succeeded().json()), ["modified notes.txt"]);
}

/// A repository names programs for git to run when it compares a file (a
/// filter). `cfc --changed` runs them, as `git status` does there; with
/// `--keep-to-project` none is run, and the file is compared as it is on disk.
#[test]
fn a_run_that_keeps_to_its_project_runs_no_filter_of_the_repository() {
    let dir = tempfile::tempdir().unwrap();
    let Some(repository) =
        cfc_test_support::repository::Repository::init(&dir.path().join("project"))
    else {
        return;
    };
    let root = repository.root();
    repository.write("a.txt", "one\n");
    repository.commit_all("first");
    if git_is_too_old_to_keep_to_a_project(root) {
        return;
    }
    repository.write(".gitattributes", "*.txt filter=mark\n");
    repository.git(&[
        "config",
        "filter.mark.clean",
        "sh -c 'echo ran > .git/clean-ran; cat'",
    ]);
    repository.git(&["config", "filter.mark.required", "true"]);
    repository.write("a.txt", "two\n");
    let marker = root.join(".git/clean-ran");

    for options in [&["--changed"][..], &["--changed", "--diff"]] {
        let mut options = options.to_vec();
        options.push("--json");
        let result = cfc(kept_at(root, &options)).succeeded().json();
        assert_eq!(
            changes(&result),
            ["untracked .gitattributes", "modified a.txt"]
        );
        assert!(!marker.exists(), "a filter was run");
    }
    // Without the option the filter is what git needs to compare the file.
    let result = cfc(at(root, &["--changed", "--diff", "--json"]))
        .succeeded()
        .json();
    assert_eq!(
        changes(&result),
        ["untracked .gitattributes", "modified a.txt"]
    );
    assert!(marker.exists(), "the filter of the repository was not run");
}

/// A budget of tokens is fitted to the files of a run that keeps to its
/// project: what such a run leaves aside takes no part of the budget and is not
/// "over" it, and the document is that of the facade.
#[cfg(unix)]
#[test]
fn a_budget_of_tokens_is_fitted_to_what_a_run_that_keeps_to_its_project_reads() {
    let (dir, root) = project_with_more();
    fs::write(dir.path().join("secret.txt"), "not of this project\n").unwrap();
    std::os::unix::fs::symlink("../secret.txt", root.join("leak.txt")).unwrap();
    let whole = kept(&root)
        .tree_scope(TreeScope::Selection)
        .run()
        .unwrap()
        .document;
    let half = tokens_of(&whole) / 2;

    for budget in [tokens_of(&whole), half] {
        let expected = kept(&root)
            .tree_scope(TreeScope::Selection)
            .token_budget(budget)
            .run()
            .unwrap();
        let text = budget.to_string();
        let run = cfc(kept_at(&root, &["--token-budget", &text]));
        assert_eq!(run.succeeded().stdout(), expected.document);
        assert!(tokens_of(&expected.document) <= budget);
        assert!(!expected.document.contains("not of this project"));

        let result = cfc(kept_at(&root, &["--token-budget", &text, "--json"]))
            .succeeded()
            .json();
        assert_eq!(
            result["files"],
            files_as_the_server_reports_them(&expected.report)
        );
        assert_eq!(
            left_out_for(&root, &result, "link_out_of_project"),
            ["leak.txt"]
        );
        // All of it fits the first budget, and not the second.
        assert_eq!(over_budget(&root, &result).is_empty(), budget != half);
        // The plan of the run names the same files.
        let mut arguments = vec!["plan".into()];
        arguments.extend(kept_at(&root, &["--token-budget", &text, "--json"]));
        let plan = cfc(arguments).succeeded().json();
        assert_eq!(over_budget(&root, &plan), over_budget(&root, &result));
        assert_eq!(
            left_out_for(&root, &plan, "link_out_of_project"),
            ["leak.txt"]
        );
    }
    // A named link out of the project is refused before anything is fitted.
    let text = half.to_string();
    let run = cfc(kept_at(
        &root,
        &["--token-budget", &text, "--file", "leak.txt", "--json"],
    ));
    run.json_error(2, "outside_project");
}

/// The output file is followed through a link, and a project that is not
/// trusted may hold one under the name the document is written to. A run that
/// keeps to its project writes into the project only where the file stays in
/// it, and creates nothing before it has said so.
#[cfg(unix)]
#[test]
fn a_run_that_keeps_to_its_project_writes_through_no_link_out_of_it() {
    use std::os::unix::fs::symlink;
    let (dir, root) = project();
    let outside = dir.path().join("outside");
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join("profile"), "not to be replaced\n").unwrap();
    symlink("../outside/profile", root.join("context.txt")).unwrap();
    symlink("../outside/new.txt", root.join("fresh.txt")).unwrap();
    symlink("../outside", root.join("out")).unwrap();

    for file in ["context.txt", "fresh.txt", "out/document.txt"] {
        let path = root.join(file);
        let run = cfc(kept_at(&root, &["-o", path.to_str().unwrap(), "--json"]));
        let error = run.json_error(2, "outside_project");
        assert_eq!(Path::new(error["path"].as_str().unwrap()), path);
        assert!(error["message"]
            .as_str()
            .unwrap()
            .contains("--keep-to-project"));
        // Relative to the working directory, the same.
        let run = at_no_home(env!("CARGO_BIN_EXE_cfc"))
            .current_dir(&root)
            .args([".", "--keep-to-project", "-o", file])
            .output()
            .unwrap();
        assert_eq!(run.status.code(), Some(2), "{file}");
    }
    assert_eq!(names_in(&outside), ["profile"], "nothing was created");
    assert_eq!(
        fs::read_to_string(outside.join("profile")).unwrap(),
        "not to be replaced\n"
    );

    // A file outside the project is where its caller wants the document, by its
    // own name, by a link of the caller, or from inside the project with `..`.
    let expected = kept(&root).run().unwrap().document;
    let beside = dir.path().join("document.txt");
    symlink("document.txt", dir.path().join("latest.txt")).unwrap();
    for file in ["document.txt", "latest.txt"] {
        let path = dir.path().join(file);
        cfc(kept_at(&root, &["-o", path.to_str().unwrap()])).succeeded();
        assert_eq!(fs::read_to_string(&beside).unwrap(), expected);
        fs::remove_file(&beside).unwrap();
    }
    let run = at_no_home(env!("CARGO_BIN_EXE_cfc"))
        .current_dir(root.join("src"))
        .args(["..", "--keep-to-project", "--no-header"])
        .args(["-o", "../../document.txt"])
        .output()
        .unwrap();
    assert_eq!(run.status.code(), Some(0), "{run:?}");
    assert_eq!(fs::read_to_string(&beside).unwrap(), expected);

    // A file of the project, and a link in it that stays in it, are written and
    // left out of the document, as ever.
    for (file, written) in [("direct.txt", "direct.txt"), ("inner.txt", "behind.txt")] {
        let path = root.join(file);
        if file != written {
            symlink(written, &path).unwrap();
        }
        for _ in 0..2 {
            let run = cfc(kept_at(&root, &["-o", path.to_str().unwrap(), "--json"]));
            let result = run.succeeded().json();
            assert_eq!(embedded(&root, &result).len(), 5, "{file}");
        }
        assert_eq!(fs::read_to_string(root.join(written)).unwrap(), expected);
        fs::remove_file(root.join(written)).unwrap();
        fs::remove_file(&path).ok();
    }

    // What is there and no file would hold its writer as it holds a reader.
    use std::os::unix::ffi::OsStrExt;
    let fifo = root.join("pipe");
    let name = std::ffi::CString::new(fifo.as_os_str().as_bytes()).unwrap();
    assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o644) }, 0);
    let run = cfc(kept_at(&root, &["-o", fifo.to_str().unwrap(), "--json"]));
    run.json_error(2, "not_a_file");

    // Without the option a link at the output file is followed wherever it
    // leads, as ever.
    fs::remove_file(&fifo).unwrap();
    let path = root.join("fresh.txt");
    cfc(at(&root, &["-o", path.to_str().unwrap()])).succeeded();
    assert_eq!(names_in(&outside), ["new.txt", "profile"]);
}

/// Whether an output file is one of the project is not read off its spelling:
/// a project is spelled through a link, in another case, by the name the file
/// system resolves it to, or from the working directory with `..`, and the
/// project a run is given need not be spelled as its output file is. However
/// the two are written, a file behind a link of the project that leads out of
/// it is refused and nothing is created; a file that only passes the project on
/// its way elsewhere, or stays in it, is written.
#[cfg(unix)]
#[test]
fn an_output_file_enters_the_project_however_the_two_are_spelled() {
    use std::os::unix::fs::symlink;
    let dir = tempfile::tempdir().unwrap();
    // The directory as it is named and as the file system resolves it, which
    // differ where the temporary directory lies behind a link (macOS).
    let named = dir.path().to_path_buf();
    let resolved = named.canonicalize().unwrap();
    let repo = named.join("repo");
    let outside = named.join("outside");
    fs::create_dir_all(repo.join("sub")).unwrap();
    fs::create_dir_all(outside.join("dir")).unwrap();
    fs::write(repo.join("a.txt"), "a\n").unwrap();
    symlink("../outside/dir", repo.join("l_dir")).unwrap();
    symlink("repo", named.join("alias")).unwrap();

    let run = |directory: &Path, root: &str, output: &str| {
        at_no_home(env!("CARGO_BIN_EXE_cfc"))
            .current_dir(directory)
            .args([root, "--keep-to-project", "--no-header", "--json"])
            .args(["-o", output])
            .output()
            .unwrap()
    };
    let in_named = |path: &str| named.join(path).to_str().unwrap().to_string();
    let in_resolved = |path: &str| resolved.join(path).to_str().unwrap().to_string();

    let mut refused: Vec<(&str, PathBuf, String, String)> = vec![
        (
            "back out of a directory and through the link",
            named.clone(),
            "repo".into(),
            "repo/sub/../l_dir/new.txt".into(),
        ),
        (
            "from a directory of the project, both relative",
            repo.join("sub"),
            "..".into(),
            "../l_dir/new.txt".into(),
        ),
        (
            "the project through a link, the file not",
            named.clone(),
            "alias".into(),
            "repo/l_dir/new.txt".into(),
        ),
        (
            "the file through a link, the project not",
            named.clone(),
            "repo".into(),
            "alias/l_dir/new.txt".into(),
        ),
        (
            "the project as it is named, the file as it is resolved",
            named.clone(),
            in_named("repo"),
            in_resolved("repo/l_dir/new.txt"),
        ),
        (
            "the project as it is resolved, the file as it is named",
            named.clone(),
            in_resolved("repo"),
            in_named("repo/l_dir/new.txt"),
        ),
        (
            "the project relative, the file absolute",
            repo.clone(),
            ".".into(),
            in_named("repo/l_dir/new.txt"),
        ),
        (
            "the project relative, the file absolute and resolved",
            repo.clone(),
            ".".into(),
            in_resolved("repo/l_dir/new.txt"),
        ),
        (
            "through the link and a step back from where it leads",
            named.clone(),
            "repo".into(),
            "repo/l_dir/../new.txt".into(),
        ),
    ];
    // In another case, where the file system takes the two for one name.
    if named.join("REPO").exists() {
        refused.push((
            "the file in another case",
            named.clone(),
            "repo".into(),
            "REPO/l_dir/new.txt".into(),
        ));
        refused.push((
            "the link in another case",
            named.clone(),
            "repo".into(),
            "repo/L_DIR/new.txt".into(),
        ));
    }
    for (case, directory, root, output) in &refused {
        let run = run(directory, root, output);
        assert_eq!(run.status.code(), Some(2), "{case}: {run:?}");
        let error: Value = serde_json::from_slice(&run.stdout).unwrap();
        assert_eq!(error["error"]["kind"], "outside_project", "{case}");
        assert_eq!(names_in(&outside), ["dir"], "{case}");
        assert!(names_in(&outside.join("dir")).is_empty(), "{case}");
    }

    // A file that is not one of the project, though its path passes it, and a
    // file of the project, however it is spelled.
    let written = [
        (repo.clone(), ".", "../beside.txt".to_string(), "beside.txt"),
        (
            repo.join("sub"),
            "..",
            "../../beside.txt".into(),
            "beside.txt",
        ),
        (
            named.clone(),
            "repo",
            "repo/../beside.txt".into(),
            "beside.txt",
        ),
        (
            named.clone(),
            "alias",
            in_resolved("repo/in.txt"),
            "repo/in.txt",
        ),
        (
            named.clone(),
            "repo",
            "alias/sub/../in.txt".into(),
            "repo/in.txt",
        ),
        (repo.join("sub"), "..", "in.txt".into(), "repo/sub/in.txt"),
    ];
    for (directory, root, output, file) in &written {
        let run = run(directory, root, output);
        assert_eq!(run.status.code(), Some(0), "{output}: {run:?}");
        let file = named.join(file);
        assert!(
            fs::read_to_string(&file).unwrap().contains("a.txt"),
            "{output}"
        );
        fs::remove_file(file).unwrap();
    }
    assert!(names_in(&outside.join("dir")).is_empty());
}

/// Git gives up on a comparison where a FIFO lies in the place of a file it
/// tracks. A run that keeps to its project does not fail for it: the file has
/// changed, and the run says that it is none.
#[cfg(unix)]
#[test]
fn a_fifo_in_the_place_of_a_tracked_file_does_not_fail_the_changed_files() {
    use std::os::unix::ffi::OsStrExt;
    let dir = tempfile::tempdir().unwrap();
    let Some(repository) =
        cfc_test_support::repository::Repository::init(&dir.path().join("project"))
    else {
        return;
    };
    let root = repository.root();
    repository.write("a.txt", "one\n");
    repository.write("b.txt", "one\n");
    repository.commit_all("first");
    if git_is_too_old_to_keep_to_a_project(root) {
        return;
    }
    fs::remove_file(root.join("a.txt")).unwrap();
    let name = std::ffi::CString::new(root.join("a.txt").as_os_str().as_bytes()).unwrap();
    assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o644) }, 0);
    repository.write("b.txt", "two\n");

    let options = ["--changed", "--diff", "--json", "--include-document"];
    let result = cfc(kept_at(root, &options)).succeeded().json();
    assert_eq!(changes(&result), ["modified a.txt", "modified b.txt"]);
    assert_eq!(left_out_for(root, &result, "special_file"), ["a.txt"]);
    assert_eq!(embedded(root, &result), ["b.txt"]);
    assert!(result["document"]
        .as_str()
        .unwrap()
        .contains("-one\n+two\n"));
    // A run that reads wherever it is led would open it: git says what it is.
    let run = cfc(at(root, &["--changed", "--json"]));
    let error = run.json_error(1, "git");
    assert!(
        error["message"]
            .as_str()
            .unwrap()
            .contains("unsupported file type"),
        "{error}"
    );
}
