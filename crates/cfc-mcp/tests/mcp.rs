//! The binary `cfc-mcp` as an MCP client meets it: a process that speaks JSON-RPC
//! on standard input and output.
//!
//! Every test starts the server on directories below a temporary one and talks to
//! it the way a client does. What a document or a plan has to look like is not
//! tested here (that is the core's to say): what the server answers is compared
//! with what the facade of the core, and the JSON of `cfc`, make of the same
//! options.

use cfc_core::token_counter::count_tokens;
use cfc_core::{CancellationToken, Concat, Format, Header, TreeScope};
use cfc_interface::json::{ConcatOutput, PlanOutput, TokensOutput};
use serde_json::{json, Value};
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::thread::JoinHandle;
use std::time::Duration;
use tempfile::TempDir;

/// How long a test waits for an answer of the server before it gives up.
const PATIENCE: Duration = Duration::from_secs(60);

/// The version of the protocol the tests speak.
const PROTOCOL: &str = "2025-06-18";

// --- the client ---------------------------------------------------------------

/// A client of a running server.
struct Client {
    child: Child,
    stdin: Option<ChildStdin>,
    /// What the server writes to standard output, message by message.
    messages: Receiver<Value>,
    stderr: JoinHandle<String>,
    /// The notifications that arrived while a response was waited for.
    notifications: Vec<Value>,
    last_id: u64,
}

/// What a server left behind when its client went away.
struct Ended {
    status: ExitStatus,
    stderr: String,
    /// The messages nobody had read.
    unread: Vec<Value>,
}

thread_local! {
    /// The `PATH` the next server a test starts on this thread is started with,
    /// if it is to be another than that of the tests.
    static PATH_OF_THE_NEXT_SERVER: std::cell::RefCell<Option<std::ffi::OsString>> =
        const { std::cell::RefCell::new(None) };
    /// The home directory of the user the next server a test starts on this
    /// thread runs as, if it is to have one: where its global gitignore is.
    static HOME_OF_THE_NEXT_SERVER: std::cell::RefCell<Option<PathBuf>> =
        const { std::cell::RefCell::new(None) };
}

impl Client {
    /// Starts the server with `arguments`, without the handshake.
    fn spawn(arguments: &[&std::ffi::OsStr]) -> Self {
        // What the server and the git it asks read of a home directory is the
        // same on every machine: nothing, or what the test has put there.
        let program = env!("CARGO_BIN_EXE_cfc-mcp");
        let mut command = match HOME_OF_THE_NEXT_SERVER.with(|home| home.borrow_mut().take()) {
            Some(home) => cfc_test_support::repository::at_home(&home, program),
            None => cfc_test_support::repository::at_no_home(program),
        };
        // And, for a test that says so, with more programs to be found.
        if let Some(path) = PATH_OF_THE_NEXT_SERVER.with(|path| path.borrow_mut().take()) {
            command.env("PATH", path);
        }
        let mut child = command
            .args(arguments)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        let (sender, messages) = mpsc::channel();
        std::thread::spawn(move || {
            for line in stdout.lines() {
                let line = line.unwrap();
                // Standard output carries the protocol and nothing else: every
                // line is a message.
                let message: Value = serde_json::from_str(&line).unwrap_or_else(|error| {
                    panic!("no JSON on standard output: {line:?}: {error}")
                });
                assert_eq!(message["jsonrpc"], "2.0", "{line}");
                if sender.send(message).is_err() {
                    break;
                }
            }
        });
        let mut stderr = child.stderr.take().unwrap();
        let stderr = std::thread::spawn(move || {
            let mut text = String::new();
            stderr.read_to_string(&mut text).unwrap();
            text
        });
        Self {
            stdin: child.stdin.take(),
            child,
            messages,
            stderr,
            notifications: Vec::new(),
            last_id: 0,
        }
    }

    /// Starts the server on `roots` with more `options`, and shakes hands.
    fn start_with(roots: &[&Path], options: &[&str]) -> (Self, Value) {
        let mut arguments: Vec<&std::ffi::OsStr> = Vec::new();
        for root in roots {
            arguments.extend(["--root".as_ref(), root.as_os_str()]);
        }
        arguments.extend(options.iter().map(std::ffi::OsStr::new));
        let mut client = Self::spawn(&arguments);
        let initialized = client.request(
            "initialize",
            json!({
                "protocolVersion": PROTOCOL,
                "capabilities": {},
                "clientInfo": {"name": "cfc-mcp-tests", "version": "0"},
            }),
        );
        client.notify("notifications/initialized", json!({}));
        (client, initialized)
    }

    /// Starts the server on `roots`.
    fn start(roots: &[&Path]) -> Self {
        Self::start_with(roots, &[]).0
    }

    fn write(&mut self, message: &Value) {
        self.write_line(&message.to_string());
    }

    fn write_line(&mut self, line: &str) {
        let stdin = self.stdin.as_mut().unwrap();
        writeln!(stdin, "{line}").unwrap();
        stdin.flush().unwrap();
    }

    /// Sends a request and returns its number, without waiting for the answer.
    fn send(&mut self, method: &str, params: Value) -> u64 {
        self.last_id += 1;
        let id = self.last_id;
        self.write(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        id
    }

    fn notify(&mut self, method: &str, params: Value) {
        self.write(&json!({"jsonrpc": "2.0", "method": method, "params": params}));
    }

    /// The answer to the request `id`: its response or its error. Notifications
    /// that arrive before it are kept.
    #[track_caller]
    fn answer(&mut self, id: u64) -> Value {
        loop {
            let message = self
                .messages
                .recv_timeout(PATIENCE)
                .unwrap_or_else(|error| panic!("no answer to request {id}: {error}"));
            if message.get("id") == Some(&json!(id)) {
                return message;
            }
            assert!(
                message.get("id").is_none() && message["method"].is_string(),
                "an answer nobody asked for: {message}"
            );
            self.notifications.push(message);
        }
    }

    /// Sends a request and returns the result of its response.
    #[track_caller]
    fn request(&mut self, method: &str, params: Value) -> Value {
        let id = self.send(method, params);
        let answer = self.answer(id);
        assert!(answer.get("error").is_none(), "{method} failed: {answer}");
        answer["result"].clone()
    }

    /// Calls a tool and returns the result of the call, failed or not.
    #[track_caller]
    fn call(&mut self, tool: &str, arguments: Value) -> ToolResult {
        ToolResult(self.request("tools/call", json!({"name": tool, "arguments": arguments})))
    }

    /// Closes the connection and waits for the server to end.
    fn close(mut self) -> Ended {
        drop(self.stdin.take());
        let status = self.child.wait().unwrap();
        Ended {
            status,
            stderr: self.stderr.join().unwrap(),
            unread: self.messages.iter().collect(),
        }
    }
}

/// The result of a tool call.
#[derive(Debug)]
struct ToolResult(Value);

impl ToolResult {
    /// The text blocks of the result.
    #[track_caller]
    fn texts(&self) -> Vec<&str> {
        self.0["content"]
            .as_array()
            .unwrap_or_else(|| panic!("no content: {}", self.0))
            .iter()
            .map(|block| {
                assert_eq!(block["type"], "text", "{block}");
                block["text"].as_str().unwrap()
            })
            .collect()
    }

    /// The JSON of a tool that succeeded: its structured content, which the last
    /// text block spells out as `cfc` would write it. The texts before it are
    /// returned with it.
    #[track_caller]
    fn succeeded(&self) -> (Vec<&str>, &Value) {
        assert_eq!(self.0["isError"], false, "{}", self.0);
        let mut texts = self.texts();
        let structured = &self.0["structuredContent"];
        assert_eq!(structured["schema_version"], 1, "{}", self.0);
        let json = texts.pop().unwrap();
        assert!(!json.contains('\n'), "one line: {json}");
        assert_eq!(&serde_json::from_str::<Value>(json).unwrap(), structured);
        (texts, structured)
    }

    /// The error of a tool that failed with `kind`, and the hint that follows it,
    /// if one does.
    #[track_caller]
    fn failed(&self, kind: &str) -> (Value, Option<&str>) {
        assert_eq!(self.0["isError"], true, "{}", self.0);
        // The structured content of a result is the object of a success (the
        // output schema of the tool says so): a failure has none.
        assert!(self.0.get("structuredContent").is_none(), "{}", self.0);
        let texts = self.texts();
        assert!((1..=2).contains(&texts.len()), "{texts:?}");
        let failure: Value = serde_json::from_str(texts[0]).unwrap();
        assert_eq!(failure["schema_version"], 1, "{}", self.0);
        let error = failure["error"].clone();
        assert_eq!(error["kind"], kind, "{}", self.0);
        assert!(error["message"]
            .as_str()
            .is_some_and(|text| !text.is_empty()));
        assert!(error.get("path").is_some(), "{error}");
        (error, texts.get(1).copied())
    }

    /// How much of the result counts against the limit of the server: its texts,
    /// and its structured content.
    fn size(&self) -> u64 {
        let texts: usize = self.texts().iter().map(|text| text.len()).sum();
        let structured = self.0["structuredContent"].to_string().len();
        (texts + structured) as u64
    }
}

// --- the projects ---------------------------------------------------------------

/// A temporary directory, resolved as the server resolves the paths it is given,
/// with a project named `project` in a directory the server is to serve, and a
/// directory beside it that it is not:
///
/// ```text
/// served/project/
/// ├── docs/guide.md         "# Guide\nSee Main.\n"
/// ├── src/lib.rs            "pub fn lib() {}\n"
/// ├── src/main.rs           "fn main() { lib(); }\n"
/// ├── target/out.log        (ignored by .gitignore)
/// ├── .gitignore            "target/\n"
/// ├── logo.png              (binary)
/// └── notes.txt             "main points\n"
/// outside/secret.txt        "not for the agent\n"
/// ```
struct Fixture {
    _dir: TempDir,
    base: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let base = dunce::canonicalize(dir.path()).unwrap();
        let root = base.join("served").join("project");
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
        fs::create_dir(base.join("outside")).unwrap();
        fs::write(base.join("outside/secret.txt"), "not for the agent\n").unwrap();
        Self { _dir: dir, base }
    }

    /// The directory the server serves.
    fn served(&self) -> PathBuf {
        self.base.join("served")
    }

    fn project(&self) -> PathBuf {
        self.served().join("project")
    }

    fn outside(&self) -> PathBuf {
        self.base.join("outside")
    }

    /// A server on the served directory.
    fn client(&self) -> Client {
        Client::start(&[&self.served()])
    }
}

/// The run of the facade a tool call without arguments is compared with: what the
/// server makes of the defaults.
///
/// Its global gitignore is an empty one, as that of the servers these tests
/// start is (a home directory that is not there): such a run reads the one of
/// the user, and the user of this process is whoever runs the tests.
fn facade(root: &Path) -> Concat<'static> {
    Concat::new(root)
        .header(Header::None)
        .keep_to_project(true)
        .global_gitignore_of_a_test(&[])
}

/// A value as JSON that is the same on every machine: the temporary directory is
/// `[TMP]`, paths are written with `/`, and the fields of an object are in the
/// order of their names.
fn portable(value: &Value, temporary: &Path) -> String {
    fn walk(value: &Value, temporary: &str) -> Value {
        match value {
            Value::String(text) if text.contains(temporary) => {
                Value::String(text.replace(temporary, "[TMP]").replace('\\', "/"))
            }
            Value::Array(values) => values.iter().map(|value| walk(value, temporary)).collect(),
            Value::Object(fields) => {
                let mut names: Vec<&String> = fields.keys().collect();
                names.sort();
                let mut sorted = serde_json::Map::new();
                for name in names {
                    let field = match (&fields[name], name.as_str()) {
                        (Value::String(text), "display_path") => {
                            Value::String(text.replace('\\', "/"))
                        }
                        (field, _) => walk(field, temporary),
                    };
                    sorted.insert(name.clone(), field);
                }
                Value::Object(sorted)
            }
            other => other.clone(),
        }
    }
    serde_json::to_string_pretty(&walk(value, temporary.to_str().unwrap())).unwrap()
}

/// The relative paths of the files of a JSON result that `keep` keeps.
fn files_where(result: &Value, keep: impl Fn(&Value) -> bool) -> Vec<&str> {
    result["files"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|file| keep(file))
        .map(|file| file["relative_path"].as_str().unwrap())
        .collect()
}

/// The files whose content is in the document of a JSON result.
fn embedded(result: &Value) -> Vec<&str> {
    files_where(result, |file| {
        file["in_document"] == true && file["skipped"].is_null()
    })
}

// --- the handshake and the tools -------------------------------------------------

#[test]
fn the_server_introduces_itself() {
    let fixture = Fixture::new();
    let (client, initialized) = Client::start_with(&[&fixture.served()], &[]);

    assert_eq!(initialized["protocolVersion"], PROTOCOL);
    assert_eq!(initialized["serverInfo"]["name"], "cfc-mcp");
    assert_eq!(
        initialized["serverInfo"]["version"],
        env!("CARGO_PKG_VERSION")
    );
    assert!(initialized["capabilities"]["tools"].is_object());
    // It says where it reads and how much it returns: a model has nothing else to
    // go by.
    let instructions = initialized["instructions"].as_str().unwrap();
    let served = fixture.served();
    assert!(
        instructions.contains(served.to_str().unwrap()),
        "{instructions}"
    );
    assert!(instructions.contains("4194304 bytes"), "{instructions}");
    assert!(instructions.contains("`plan` first"), "{instructions}");

    let ended = client.close();
    assert!(ended.status.success(), "{}", ended.stderr);
    assert_eq!(ended.stderr, "");
    assert!(ended.unread.is_empty(), "{:?}", ended.unread);
}

/// The tools as a client lists them: their names, what they say about themselves,
/// and the schema of their arguments. A change here is a change of what a model
/// reads.
#[test]
fn the_tools_are_listed_with_their_schemas() {
    let fixture = Fixture::new();
    let mut client = fixture.client();
    let listed = client.request("tools/list", json!({}));

    let tools = listed["tools"].as_array().unwrap();
    let names: Vec<&str> = tools
        .iter()
        .map(|tool| tool["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["concat", "count_tokens", "plan"]);
    for tool in tools {
        // Nothing is written, nothing is reached beyond the file system, and a
        // call can be repeated.
        assert_eq!(
            tool["annotations"],
            json!({
                "title": tool["annotations"]["title"],
                "readOnlyHint": true,
                "destructiveHint": false,
                "idempotentHint": true,
                "openWorldHint": false,
            }),
            "{}",
            tool["name"]
        );
        assert_eq!(tool["inputSchema"]["type"], "object");
        assert_eq!(tool["inputSchema"]["additionalProperties"], false);
        // What a result holds as structured content: an object of the JSON.
        assert_eq!(tool["title"], tool["annotations"]["title"]);
        let output = &tool["outputSchema"];
        assert_eq!(output["type"], "object", "{}", tool["name"]);
        assert!(output["properties"]["schema_version"].is_object());
        assert!(output["properties"]["command"].is_object());
    }
    insta::assert_snapshot!("tools", portable(&listed["tools"], &fixture.base));
}

#[test]
fn plan_tells_what_a_run_would_embed() {
    let fixture = Fixture::new();
    let root = fixture.project();
    let mut client = fixture.client();

    let result = client.call("plan", json!({"root": "project"}));
    let (texts, plan) = result.succeeded();

    // The JSON is that of `cfc plan --json` for the same run.
    let expected = facade(&root).plan().unwrap();
    let files = expected.expected_files().unwrap();
    assert_eq!(
        plan,
        &serde_json::to_value(PlanOutput::new(&expected, &files)).unwrap()
    );
    assert_eq!(plan["root"], json!(root));
    assert_eq!(
        embedded(plan),
        [
            ".gitignore",
            "docs/guide.md",
            "notes.txt",
            "src/lib.rs",
            "src/main.rs"
        ]
    );
    // The line is the one `cfc` writes: the fields in the order of the schema.
    let line = result.texts()[1];
    assert_eq!(
        line,
        serde_json::to_string(&PlanOutput::new(&expected, &files)).unwrap()
    );
    assert!(line.starts_with(r#"{"schema_version":1,"command":"plan","root":"#));

    // The estimate is not below the document and close to it. (It counts the
    // paths as they are on this machine, so it is no number for a snapshot.)
    let run = facade(&root).run().unwrap();
    let (estimated, bytes) = (
        plan["estimated_bytes"].as_u64().unwrap(),
        run.document.len() as u64,
    );
    assert!(
        (bytes..bytes + 1024).contains(&estimated),
        "{estimated} for {bytes}"
    );

    // The sentence before it sums it up, and says what the `concat` of the same
    // call would answer with, all of it: that is what the limit of the server
    // is a limit of. The number is close to the real one.
    let summary =
        format!("5 files selected (75 bytes), 1 left out, about {estimated} bytes (plain)");
    let (first, prediction) = texts[0].split_once(". ").unwrap();
    assert_eq!((first, texts.len()), (summary.as_str(), 1));
    let predicted: u64 = prediction
        .strip_prefix("A `concat` call with the same arguments would answer with about ")
        .and_then(|rest| rest.split_once(" bytes"))
        .map(|(number, _)| number.parse().unwrap())
        .unwrap_or_else(|| panic!("{prediction}"));
    assert!(
        prediction.ends_with("this server returns at most 4194304"),
        "{prediction}"
    );
    let concatenated = client.call("concat", json!({"root": "project"}));
    concatenated.succeeded();
    let answered = concatenated.size();
    assert!(
        predicted.abs_diff(answered) < 2048,
        "{predicted} for {answered}"
    );

    let mut shown = plan.clone();
    shown["estimated_bytes"] = Value::String("[checked above]".into());
    insta::assert_snapshot!("plan", portable(&shown, &fixture.base));

    // The filters are those of the facade.
    let result = client.call(
        "plan",
        json!({
            "root": root,
            "extensions": ["rs", "md"],
            "ignore": ["lib.rs"],
            "format": "markdown",
        }),
    );
    let (_, plan) = result.succeeded();
    assert_eq!(embedded(plan), ["docs/guide.md", "src/main.rs"]);
    assert_eq!(plan["format"], "markdown");
    let result = client.call(
        "plan",
        json!({"root": "project", "content_contains": "MAIN", "use_ignore_files": false}),
    );
    assert_eq!(
        embedded(result.succeeded().1),
        ["docs/guide.md", "notes.txt", "src/main.rs"]
    );
    let result = client.call(
        "plan",
        json!({"root": "project", "files": ["notes.txt", "target/out.log", "missing.txt"]}),
    );
    assert_eq!(
        embedded(result.succeeded().1),
        ["missing.txt", "notes.txt", "target/out.log"]
    );

    // Without a root: the directory the server serves.
    let result = client.call("plan", json!({}));
    let (_, plan) = result.succeeded();
    assert_eq!(plan["root"], json!(fixture.served()));
    assert_eq!(plan["counts"]["selected"], 5);
}

#[test]
fn concat_returns_the_document_and_what_it_is_made_of() {
    let fixture = Fixture::new();
    let root = fixture.project();
    let mut client = fixture.client();

    for format in Format::ALL {
        let result = client.call(
            "concat",
            json!({"root": "project", "format": format.name()}),
        );
        let (texts, summary) = result.succeeded();

        // The document is that of the facade, and the JSON that of
        // `cfc concat --json`, which does not hold the document a second time.
        let expected = facade(&root).format(*format).run().unwrap();
        assert_eq!(texts, [expected.document.as_str()], "{format}");
        assert_eq!(
            summary,
            &serde_json::to_value(ConcatOutput::new(&expected.report, None)).unwrap(),
            "{format}"
        );
        assert_eq!(summary["document"], Value::Null);
        assert_eq!(summary["output"], Value::Null);
        assert_eq!(summary["tokens"], Value::Null);
        assert_eq!(summary["bytes"], expected.document.len());
    }

    // The options that shape the document, and the tokens on request.
    let result = client.call(
        "concat",
        json!({
            "root": "project",
            "include": ["src/"],
            "tree": false,
            "absolute_paths": true,
            "binary_markers": true,
            "count_tokens": true,
        }),
    );
    let (texts, summary) = result.succeeded();
    let expected = facade(&root)
        .include(["src/"])
        .tree(false)
        .relative_paths(false)
        .binary_markers(true)
        .run()
        .unwrap();
    assert_eq!(texts, [expected.document.as_str()]);
    let tokens = count_tokens(&expected.document, &CancellationToken::new()).unwrap();
    assert_eq!(
        summary,
        &serde_json::to_value(ConcatOutput::new(&expected.report, Some(tokens))).unwrap()
    );
    assert_eq!(
        summary["tokens"],
        json!({"encoding": "cl100k_base", "count": tokens})
    );

    // A header only on request: without one, a document is the same every time.
    let with_header = client.call("concat", json!({"root": "project", "header": true}));
    let (texts, _) = with_header.succeeded();
    let without = facade(&root).run().unwrap().document;
    assert!(texts[0].ends_with(&without) && texts[0].len() > without.len());

    // The summary of a run, as a client reads it.
    let result = client.call("concat", json!({"root": "project", "count_tokens": true}));
    let mut shown = result.succeeded().1.clone();
    // The count depends on the name of the temporary directory (it differs between
    // runs and platforms): it is checked against the document instead.
    let document = facade(&root).run().unwrap().document;
    let tokens = count_tokens(&document, &CancellationToken::new()).unwrap();
    assert_eq!(shown["tokens"]["count"], json!(tokens));
    shown["tokens"]["count"] = Value::String("[checked above]".into());
    insta::assert_snapshot!("concat", portable(&shown, &fixture.base));
}

#[test]
fn count_tokens_counts_a_text() {
    let fixture = Fixture::new();
    let mut client = fixture.client();
    let text = "Counting tokens is a step of its own.\n".repeat(50);

    let result = client.call("count_tokens", json!({"text": text}));
    let (texts, counted) = result.succeeded();
    let tokens = count_tokens(&text, &CancellationToken::new()).unwrap();
    assert_eq!(
        counted,
        &serde_json::to_value(TokensOutput::new(None, text.len() as u64, tokens)).unwrap()
    );
    assert_eq!(
        texts,
        [format!(
            "{tokens} tokens (cl100k_base), {} bytes",
            text.len()
        )]
    );

    let result = client.call("count_tokens", json!({"text": ""}));
    assert_eq!(result.succeeded().1["tokens"]["count"], 0);
}

// --- the roots -------------------------------------------------------------------

/// A project outside the directories the server serves is refused, however it is
/// named, and whether it is there or not; nothing of it is told.
#[test]
fn a_root_outside_the_served_directories_is_refused() {
    let fixture = Fixture::new();
    let mut client = fixture.client();
    let outside = fixture.outside();
    let served = fixture.served();
    fs::create_dir(outside.join("sub")).unwrap();

    let roots = [
        json!(outside),
        json!(outside.join("missing")),
        json!(fixture.base),
        json!(".."),
        json!("../outside"),
        json!("project/../../outside"),
        json!(served.join("..").join("outside")),
    ];
    for tool in ["plan", "concat"] {
        for root in &roots {
            let result = client.call(tool, json!({"root": root}));
            let (error, hint) = result.failed("outside_project");
            let message = error["message"].as_str().unwrap();
            assert!(message.starts_with("Outside the project: "), "{message}");
            assert!(!result.0.to_string().contains("not for the agent"));
            // What can be done about it: the hint names where the server reads.
            let hint = hint.unwrap();
            assert!(hint.contains(served.to_str().unwrap()), "{hint}");
        }
    }
    // Out of the served directories and back in is out: what the path names on
    // its way is not looked at, so the answer cannot tell whether it exists. By way
    // of a directory that is there, one that is not, and a file; relative and
    // absolute; from the top of the file system.
    let top = fixture.base.ancestors().last().unwrap();
    let down = fixture.base.strip_prefix(top).unwrap();
    for through in ["sub", "missing", "secret.txt"] {
        let roots = [
            json!(format!("../outside/{through}/../../served/project")),
            json!(outside.join(through).join("../../served/project")),
            json!(top
                .join(format!("no-such-directory-{through}/.."))
                .join(down)
                .join("served")),
        ];
        for root in roots {
            let result = client.call("plan", json!({"root": root, "tree": false}));
            result.failed("outside_project");
        }
        let files = [
            json!(format!(
                "../../outside/{through}/../../served/project/src/main.rs"
            )),
            json!(outside
                .join(through)
                .join("../../served/project/src/main.rs")),
        ];
        for file in files {
            let result = client.call("concat", json!({"root": "project", "files": [file]}));
            result.failed("outside_project");
        }
    }
    // Up to what lies above the served directory and straight back down is a way
    // inside it.
    let result = client.call("plan", json!({"root": "../served/project"}));
    assert_eq!(result.succeeded().1["counts"]["selected"], 5);

    // A directory below a served one that is not there is said to be not there.
    let result = client.call("plan", json!({"root": "project/missing"}));
    let (error, hint) = result.failed("io");
    assert_eq!(error["path"], json!(served.join("project").join("missing")));
    assert_eq!(hint, None);
    // A file is no project.
    let result = client.call("plan", json!({"root": "project/notes.txt"}));
    result.failed("io");
}

/// A server on several directories serves each of them, and a relative root is
/// relative to the first.
#[test]
fn every_served_directory_is_served() {
    let fixture = Fixture::new();
    let (served, outside) = (fixture.served(), fixture.outside());
    let mut client = Client::start(&[&outside, &served]);

    let result = client.call("concat", json!({"tree": false}));
    let (texts, summary) = result.succeeded();
    assert_eq!(summary["root"], json!(outside));
    assert!(texts[0].contains("not for the agent\n"));
    let result = client.call("plan", json!({"root": served.join("project")}));
    assert_eq!(result.succeeded().1["counts"]["selected"], 5);
    client
        .call("plan", json!({"root": fixture.base}))
        .failed("outside_project");
}

/// What the user who runs the server hides everywhere stays out of what the
/// server answers: the global gitignore of that user decides, as it does for
/// `cfc`, and so does the `.git/info/exclude` of a repository the server serves.
/// A project names neither: the configuration of its repository is not asked
/// where the global file is, and an exclude file that is a link is not read.
#[test]
fn the_global_gitignore_of_the_user_and_the_exclude_file_hide_what_they_name() {
    let fixture = Fixture::new();
    let home = fixture.base.join("home");
    let repo = fixture.served().join("repo");
    let backend = repo.join("backend");
    fs::create_dir_all(home.join(".config/git")).unwrap();
    fs::create_dir_all(repo.join(".git/info")).unwrap();
    fs::create_dir_all(&backend).unwrap();
    fs::write(home.join(".config/git/ignore"), ".env\n").unwrap();
    fs::write(repo.join(".git/info/exclude"), "*.local\n").unwrap();
    // The repository says the global file is another one: it is not asked.
    fs::write(fixture.outside().join("rules"), "*.rs\n").unwrap();
    fs::write(
        repo.join(".git/config"),
        format!(
            "[core]\n\texcludesFile = {}\n",
            fixture
                .outside()
                .join("rules")
                .to_string_lossy()
                .replace('\\', "/")
        ),
    )
    .unwrap();
    fs::write(repo.join(".env"), "TOKEN=hunter2\n").unwrap();
    fs::write(backend.join(".env"), "TOKEN=hunter2\n").unwrap();
    fs::write(backend.join("notes.local"), "mine\n").unwrap();
    fs::write(backend.join("app.rs"), "fn app() {}\n").unwrap();

    HOME_OF_THE_NEXT_SERVER.with(|next| *next.borrow_mut() = Some(home.clone()));
    let mut client = fixture.client();
    let result = client.call("concat", json!({"root": "repo/backend"}));
    let (texts, summary) = result.succeeded();
    assert_eq!(embedded(summary), ["app.rs"]);
    assert!(!texts[0].contains("hunter2") && !texts[0].contains(".env"));
    let result = client.call("plan", json!({"root": "repo"}));
    assert_eq!(embedded(result.succeeded().1), ["backend/app.rs"]);
    // Switched off with the other ignore files, and a file that is named is
    // taken, as ever.
    let result = client.call(
        "plan",
        json!({"root": "repo/backend", "use_ignore_files": false}),
    );
    assert_eq!(
        embedded(result.succeeded().1),
        [".env", "app.rs", "notes.local"]
    );
    let result = client.call("plan", json!({"root": "repo/backend", "files": [".env"]}));
    assert_eq!(embedded(result.succeeded().1), [".env"]);

    // An exclude file that is a link is not read, wherever it leads: what the
    // server lists tells nothing about the file at its end.
    #[cfg(unix)]
    {
        fs::remove_file(repo.join(".git/info/exclude")).unwrap();
        std::os::unix::fs::symlink(
            fixture.outside().join("rules"),
            repo.join(".git/info/exclude"),
        )
        .unwrap();
        for root in ["repo", "repo/backend"] {
            let result = client.call("plan", json!({"root": root}));
            let listed = embedded(result.succeeded().1).join(" ");
            assert!(listed.contains("app.rs"), "{root}: {listed}");
            assert!(listed.contains("notes.local"), "{root}: {listed}");
            assert!(!listed.contains(".env"), "{root}: {listed}");
        }
    }
    let ended = client.close();
    assert!(ended.status.success(), "{}", ended.stderr);

    // A server of a user without a global gitignore lists the file.
    let mut client = fixture.client();
    let result = client.call("plan", json!({"root": "repo/backend"}));
    assert!(embedded(result.succeeded().1).contains(&".env"));
    let ended = client.close();
    assert!(ended.status.success(), "{}", ended.stderr);
}

/// A project below the root of its repository is seen as git sees it: the ignore
/// files of the directories above it decide, as far as the server serves them.
/// Above what it serves the server reads nothing, and so tells nothing.
#[test]
fn the_ignore_files_above_a_project_are_read_inside_the_served_directories() {
    let fixture = Fixture::new();
    let repo = fixture.served().join("repo");
    let backend = repo.join("backend");
    fs::create_dir_all(repo.join(".git")).unwrap();
    fs::create_dir_all(&backend).unwrap();
    fs::write(repo.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
    fs::write(repo.join(".gitignore"), ".env\n*.pem\n").unwrap();
    fs::write(backend.join(".env"), "TOKEN=hunter2\n").unwrap();
    fs::write(backend.join("server.pem"), "a key\n").unwrap();
    fs::write(backend.join("app.rs"), "fn app() {}\n").unwrap();

    // The repository is served: its rules hide what they hide for git.
    let mut client = fixture.client();
    for root in [json!("repo/backend"), json!(backend)] {
        let result = client.call("concat", json!({"root": root}));
        let (texts, summary) = result.succeeded();
        assert_eq!(embedded(summary), ["app.rs"]);
        assert!(!texts[0].contains("hunter2") && !texts[0].contains(".env"));
    }
    let result = client.call("plan", json!({"root": "repo"}));
    assert_eq!(
        embedded(result.succeeded().1),
        [".gitignore", "backend/app.rs"]
    );
    // Switched off with the other ignore files, and a file that is named is taken.
    let result = client.call(
        "plan",
        json!({"root": "repo/backend", "use_ignore_files": false}),
    );
    assert_eq!(
        embedded(result.succeeded().1),
        [".env", "app.rs", "server.pem"]
    );
    let result = client.call("plan", json!({"root": "repo/backend", "files": [".env"]}));
    assert_eq!(embedded(result.succeeded().1), [".env"]);
    client.close();

    // An ignore file above the project that hides all of it is named: nothing in
    // the project tells why the answer is empty.
    fs::write(repo.join(".gitignore"), "*\n").unwrap();
    let mut client = fixture.client();
    for tool in ["plan", "concat"] {
        let result = client.call(tool, json!({"root": "repo/backend"}));
        let (_, summary) = result.succeeded();
        assert_eq!(summary["files"], json!([]));
        assert_eq!(summary["warnings"][0]["kind"], "ignored_from_above");
        assert_eq!(
            summary["warnings"][0]["path"],
            json!(repo.join(".gitignore"))
        );
        let result = client.call(tool, json!({"root": "repo/backend", "files": ["app.rs"]}));
        assert_eq!(result.succeeded().1["warnings"], json!([]));
    }
    client.close();
    fs::write(repo.join(".gitignore"), ".env\n*.pem\n").unwrap();

    // Only the project is served: what lies above it is not read, whatever it
    // says and whether it is there.
    let mut client = Client::start(&[&backend]);
    let listed = |client: &mut Client| {
        let result = client.call("plan", json!({}));
        let files: Vec<String> = embedded(result.succeeded().1)
            .into_iter()
            .map(String::from)
            .collect();
        files
    };
    let unruled = listed(&mut client);
    assert_eq!(unruled, [".env", "app.rs", "server.pem"]);
    fs::write(repo.join(".gitignore"), "app.rs\n").unwrap();
    assert_eq!(listed(&mut client), unruled);
    fs::remove_file(repo.join(".gitignore")).unwrap();
    fs::remove_dir_all(repo.join(".git")).unwrap();
    assert_eq!(listed(&mut client), unruled);
}

/// What git keeps for itself is not read on the word of a model: a call that
/// names it gets the rest of its document, and is told what was left aside.
/// Every other file that is named is embedded.
#[test]
fn named_vcs_metadata_is_reported_and_not_read() {
    let fixture = Fixture::new();
    let project = fixture.project();
    fs::create_dir_all(project.join(".git/hooks")).unwrap();
    fs::create_dir_all(project.join("vendor")).unwrap();
    fs::write(
        project.join(".git/config"),
        "url = https://user:hunter2@example.com/x.git\n",
    )
    .unwrap();
    fs::write(project.join(".git/hooks/pre-push"), "# hunter2\n").unwrap();
    fs::write(project.join("vendor/.git"), "gitdir: /elsewhere/hunter2\n").unwrap();
    fs::write(project.join(".env"), "TOKEN=in-the-env\n").unwrap();
    fs::write(project.join(".gitignore"), "target/\n.env\n").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(".git/config", project.join("alias.txt")).unwrap();
    let mut client = fixture.client();

    let named = json!([
        ".git/config",
        ".GIT/config",
        ".git",
        ".git/hooks",
        "vendor/.git",
        project.join(".git/config"),
        "src/main.rs",
        ".env",
    ]);
    let arguments = [
        json!({"root": "project", "files": named}),
        json!({"root": "project", "files": named, "use_ignore_files": false}),
        json!({"root": "project", "files": named, "content_contains": "hunter2"}),
        json!({"root": "project", "files": named, "tree_scope": "selection"}),
    ];
    for tool in ["plan", "concat"] {
        for arguments in &arguments {
            let result = client.call(tool, arguments.clone());
            let (_, summary) = result.succeeded();
            assert!(!result.0.to_string().contains("hunter2"), "{arguments}");
            let left_aside = files_where(summary, |file| {
                file["skipped"]["reason"] == "vcs_metadata"
                    && file["in_document"] == false
                    && file["size"].is_null()
            });
            assert_eq!(
                left_aside,
                [
                    ".GIT/config",
                    ".git",
                    ".git/config",
                    ".git/hooks",
                    "vendor/.git"
                ],
                "{arguments}"
            );
            if arguments.get("content_contains").is_none() {
                assert_eq!(
                    files_where(summary, |file| file["in_document"] == true),
                    [".env", "src/main.rs"],
                    "{arguments}"
                );
            }
        }
    }
    // A link to it is another name for it, named or found.
    #[cfg(unix)]
    for arguments in [
        json!({"root": "project"}),
        json!({"root": "project", "files": ["alias.txt"]}),
        json!({"root": "project", "content_contains": "hunter2"}),
    ] {
        let result = client.call("concat", arguments.clone());
        let (_, summary) = result.succeeded();
        assert!(!result.0.to_string().contains("hunter2"), "{arguments}");
        if arguments.get("content_contains").is_none() {
            assert_eq!(
                files_where(summary, |file| file["skipped"]["reason"] == "vcs_metadata"),
                ["alias.txt"],
                "{arguments}"
            );
        }
    }
    let ended = client.close();
    assert!(ended.status.success(), "{}", ended.stderr);
}

/// The root of a call is no way around it: a directory in what git keeps for
/// itself is no project of this server, under any name, there or not, and the
/// server does not start on one.
#[test]
fn a_root_in_vcs_metadata_is_refused() {
    let fixture = Fixture::new();
    let project = fixture.project();
    fs::create_dir_all(project.join(".git/info")).unwrap();
    fs::write(project.join(".git/config"), "token = SECRET_TOKEN\n").unwrap();
    fs::write(project.join(".git/info/exclude"), "# SECRET_TOKEN\n").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(".git", project.join("gdir")).unwrap();
    let mut client = fixture.client();

    let mut roots = vec![
        json!("project/.git"),
        json!("project/.GIT"),
        json!("project/.git/info"),
        json!("project/.git/missing"),
        json!(project.join(".git")),
    ];
    if cfg!(unix) {
        roots.extend([
            json!("project/gdir"),
            json!("project/gdir/info"),
            json!("project/gdir/missing"),
        ]);
    }
    for root in &roots {
        for (tool, more) in [
            ("plan", json!({})),
            ("concat", json!({"files": ["config"]})),
            ("concat", json!({"use_ignore_files": false, "tree": false})),
            ("plan", json!({"content_contains": "SECRET_TOKEN"})),
            ("plan", json!({"content_contains": "nothing like this"})),
        ] {
            let mut arguments = more.clone();
            arguments["root"] = root.clone();
            let result = client.call(tool, arguments.clone());
            let (error, hint) = result.failed("vcs_metadata");
            assert!(
                !result.0.to_string().contains("SECRET_TOKEN"),
                "{arguments}"
            );
            assert!(error["message"]
                .as_str()
                .unwrap()
                .starts_with("Inside version control metadata: "));
            assert!(hint.unwrap().contains(".git"), "{arguments}");
        }
    }
    // What is not there and not in there is what it was: a failure to read it.
    client
        .call("plan", json!({"root": "project/missing"}))
        .failed("io");
    assert!(client.call("plan", json!({"root": "project"})).0["isError"] == false);
    client.close();

    // A server on such a directory would serve nothing.
    for root in [project.join(".git"), project.join(".git/info")] {
        let output = Command::new(env!("CARGO_BIN_EXE_cfc-mcp"))
            .arg("--root")
            .arg(&root)
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1));
        assert!(output.stdout.is_empty());
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert!(
            stderr.starts_with("cfc-mcp: cannot serve the root ")
                && stderr.contains("version control"),
            "{stderr}"
        );
    }
}

/// The tree of a document is that of the project unless a call asks for the tree
/// of its selection: the facade draws both.
#[test]
fn the_tree_shows_the_selection_on_request() {
    let fixture = Fixture::new();
    let mut client = fixture.client();
    let facade = || facade(&fixture.project()).only_files(["src/main.rs"]);
    let call = |client: &mut Client, more: Value| {
        let mut arguments = json!({"root": "project", "files": ["src/main.rs"]});
        for (name, value) in more.as_object().unwrap() {
            arguments[name] = value.clone();
        }
        let result = client.call("concat", arguments);
        result.succeeded().0[0].to_string()
    };

    let of_the_selection = facade().tree_scope(TreeScope::Selection).run().unwrap();
    assert_eq!(
        call(&mut client, json!({"tree_scope": "selection"})),
        of_the_selection.document
    );
    assert!(!of_the_selection.document.contains("notes.txt"));
    let of_the_project = facade().run().unwrap().document;
    assert!(of_the_project.contains("notes.txt"));
    assert_eq!(call(&mut client, json!({})), of_the_project);
    assert_eq!(
        call(&mut client, json!({"tree_scope": "project"})),
        of_the_project
    );
    assert_eq!(
        call(
            &mut client,
            json!({"tree_scope": "selection", "tree": false})
        ),
        facade().tree(false).run().unwrap().document
    );
    client
        .call("concat", json!({"tree_scope": "files"}))
        .failed("usage");
}

/// The files a call names are files of its project: no path leads out of it.
#[test]
fn a_named_file_outside_the_project_is_refused() {
    let fixture = Fixture::new();
    let mut client = fixture.client();
    let secret = fixture.outside().join("secret.txt");

    let files = [
        json!(["../../outside/secret.txt"]),
        json!(["notes.txt", "../../outside/secret.txt"]),
        json!(["src/../../../outside/secret.txt"]),
        json!([secret]),
        json!(["../../outside/missing.txt"]),
        // Below a served directory, and not of this project.
        json!(["../other.txt"]),
    ];
    for tool in ["plan", "concat"] {
        for files in &files {
            let result = client.call(tool, json!({"root": "project", "files": files}));
            result.failed("outside_project");
            assert!(!result.0.to_string().contains("not for the agent"));
        }
    }
    // A directory of the project is one of its paths: it stands for the files
    // below it. One the scan does not list is reported, and stands for none.
    for tool in ["plan", "concat"] {
        let result = client.call(
            tool,
            json!({"root": "project", "files": ["src", "docs/guide.md", "target"]}),
        );
        let (_, summary) = result.succeeded();
        assert_eq!(
            files_where(summary, |file| file["in_document"] == true),
            ["docs/guide.md", "src/lib.rs", "src/main.rs"]
        );
        assert_eq!(
            files_where(summary, |file| file["skipped"]["reason"] == "ignored"),
            ["target"]
        );
    }
    // A directory outside the project is outside like a file.
    client
        .call("plan", json!({"root": "project", "files": [".."]}))
        .failed("outside_project");
}

/// Links are where a project could reach beyond itself. None of them does: a root
/// that is a link out of the served directories is refused, a linked directory is
/// not entered, and a file that is a link to something outside is neither read nor
/// searched, named or not. The report says which links were left aside.
#[cfg(unix)]
#[test]
fn no_link_leads_out_of_the_served_directories() {
    use std::os::unix::fs::symlink;

    let fixture = Fixture::new();
    let (root, outside) = (fixture.project(), fixture.outside());
    symlink(&outside, fixture.served().join("way-out")).unwrap();
    symlink(&outside, root.join("linked-dir")).unwrap();
    symlink(outside.join("secret.txt"), root.join("pointer.txt")).unwrap();
    symlink("../../../outside/secret.txt", root.join("src/relative.txt")).unwrap();
    symlink(root.join("pointer.txt"), root.join("hop.txt")).unwrap();
    symlink("notes.txt", root.join("inside.txt")).unwrap();
    // To nothing, outside: no different from a link to something there.
    symlink(outside.join("missing.txt"), root.join("gone.txt")).unwrap();
    let mut client = fixture.client();
    let leaks = |result: &ToolResult| result.0.to_string().contains("not for the agent");

    // A root that is a link out, and what lies behind it.
    for root in ["way-out", "project/linked-dir", "way-out/missing"] {
        let result = client.call("concat", json!({"root": root}));
        result.failed("outside_project");
        assert!(!leaks(&result));
    }

    // The project as a whole: the links that lead out are named and not read.
    let result = client.call("concat", json!({"root": "project"}));
    let (texts, summary) = result.succeeded();
    assert!(!leaks(&result));
    assert_eq!(
        files_where(summary, |file| {
            file["skipped"]["reason"] == "link_out_of_project"
        }),
        [
            "gone.txt",
            "hop.txt",
            "linked-dir",
            "pointer.txt",
            "src/relative.txt"
        ]
    );
    for name in [
        "pointer.txt",
        "relative.txt",
        "hop.txt",
        "linked-dir",
        "gone.txt",
    ] {
        assert!(!texts[0].contains(name), "{name}");
    }
    // A link that stays inside is a file of the project.
    assert!(embedded(summary).contains(&"inside.txt"));
    assert!(texts[0].contains("inside.txt\n===FILE-START===\nmain points\n"));
    let expected = facade(&root).run().unwrap();
    assert_eq!(texts, [expected.document.as_str()]);

    // Nothing is found in what such a link leads to: a search is no way to read it.
    for tool in ["plan", "concat"] {
        let result = client.call(
            tool,
            json!({"root": "project", "content_contains": "not for the agent"}),
        );
        let (_, found) = result.succeeded();
        assert_eq!(found["files"], json!([]));
        assert!(!leaks(&result));
    }

    // An ignore file that is a link out of the project is no ignore file: its
    // lines are not read, so they hide nothing, whatever they say.
    fs::write(outside.join("rules.txt"), "notes.txt\n").unwrap();
    symlink(outside.join("rules.txt"), root.join("docs/.gitignore")).unwrap();
    symlink("../../../outside/rules.txt", root.join("src/.ignore")).unwrap();
    fs::write(root.join("docs/notes.txt"), "kept\n").unwrap();
    fs::write(root.join("src/notes.txt"), "kept as well\n").unwrap();
    let result = client.call("plan", json!({"root": "project"}));
    let (_, plan) = result.succeeded();
    let listed = embedded(plan);
    assert!(
        listed.contains(&"docs/notes.txt") && listed.contains(&"src/notes.txt"),
        "{listed:?}"
    );
    let left_aside = files_where(plan, |file| {
        file["skipped"]["reason"] == "link_out_of_project"
    });
    assert!(
        left_aside.contains(&"docs/.gitignore") && left_aside.contains(&"src/.ignore"),
        "{left_aside:?}"
    );

    // Named, such a link fails the call, and so does a file behind a linked
    // directory, whether it is there or not.
    for file in [
        "pointer.txt",
        "src/relative.txt",
        "hop.txt",
        "linked-dir/secret.txt",
        "linked-dir/missing.txt",
        "linked-dir",
        "gone.txt",
    ] {
        for tool in ["plan", "concat"] {
            let result = client.call(tool, json!({"root": "project", "files": [file]}));
            result.failed("outside_project");
            assert!(!leaks(&result), "{file}");
        }
    }
    let result = client.call(
        "concat",
        json!({"root": "project", "files": ["inside.txt"], "tree": false}),
    );
    assert_eq!(embedded(result.succeeded().1), ["inside.txt"]);

    // A project that is named in another case than the disk spells it (where the
    // file system does not tell the cases apart) is the same project, answered in
    // the spelling of the disk, with the same links.
    if fixture.served().join("PROJECT").exists() {
        let result = client.call("plan", json!({"root": "PROJECT"}));
        let (_, plan) = result.succeeded();
        assert_eq!(plan["root"], json!(root));
        assert!(embedded(plan).contains(&"inside.txt"));
        assert!(files_where(plan, |file| {
            file["skipped"]["reason"] == "link_out_of_project"
        })
        .contains(&"pointer.txt"));
        let result = client.call(
            "concat",
            json!({"root": "PROJECT", "files": ["inside.txt"], "tree": false}),
        );
        assert_eq!(embedded(result.succeeded().1), ["inside.txt"]);
    }
}

// --- limits ----------------------------------------------------------------------

/// The size of the answer of `concat` or `plan` for the run `concat` over the
/// project of the fixture: the text, and the object of the JSON twice.
fn answer_size(text: &str, object: &impl serde::Serialize) -> u64 {
    let object = serde_json::to_value(object).unwrap().to_string();
    (text.len() + 2 * object.len()) as u64
}

/// An answer beyond the limit of the server is not returned, in part or whole: the
/// call fails, and says what to do. The limit is one of everything that is sent:
/// the document, and the list of its files, as text and as structured content.
#[test]
fn an_answer_beyond_the_limit_is_refused() {
    let fixture = Fixture::new();
    let root = fixture.project();
    // A file that makes the document larger than the list of its files.
    fs::write(root.join("long.txt"), "a line of many\n".repeat(1000)).unwrap();
    let run = facade(&root).run().unwrap();
    let size = answer_size(&run.document, &ConcatOutput::new(&run.report, None));

    let limit = (size - 1).to_string();
    let (mut client, initialized) =
        Client::start_with(&[&fixture.served()], &["--max-output", &limit]);
    let instructions = initialized["instructions"].as_str().unwrap();
    assert!(
        instructions.contains(&format!("{limit} bytes")),
        "{instructions}"
    );

    let result = client.call("concat", json!({"root": "project"}));
    let (error, hint) = result.failed("output_too_large");
    assert_eq!(error["limit"], size - 1);
    assert_eq!(error["path"], Value::Null);
    let hint = hint.unwrap();
    assert!(
        hint.contains("`plan`") && hint.contains("estimated_bytes"),
        "{hint}"
    );
    assert!(!result.0.to_string().contains("main points"));

    // The plan fits.
    let result = client.call("plan", json!({"root": "project"}));
    let (texts, _) = result.succeeded();
    assert!(texts[0].contains("6 files selected"), "{}", texts[0]);
    assert!(result.size() < size);
    // A selection that fits is returned.
    let result = client.call("concat", json!({"root": "project", "extensions": ["rs"]}));
    assert_eq!(
        embedded(result.succeeded().1),
        ["src/lib.rs", "src/main.rs"]
    );
    let fitting = result.size();

    // A caller may ask for less than the server allows, not for more.
    let narrowed = json!({"root": "project", "extensions": ["rs"]});
    let with_limit = |limit: u64| {
        let mut arguments = narrowed.clone();
        arguments["max_output_bytes"] = json!(limit);
        arguments
    };
    let result = client.call("concat", with_limit(fitting));
    assert_eq!(result.succeeded().1["counts"]["embedded"], 2);
    let result = client.call("concat", with_limit(fitting - 1));
    assert_eq!(result.failed("output_too_large").0["limit"], fitting - 1);
    let result = client.call("concat", with_limit(10));
    assert_eq!(result.failed("output_too_large").0["limit"], 10);
    let result = client.call(
        "concat",
        json!({"root": "project", "max_output_bytes": size * 2}),
    );
    assert_eq!(result.failed("output_too_large").0["limit"], size - 1);
    client.close();

    // With room for exactly the answer, it is returned, and it is as large as
    // the server said.
    let limit = size.to_string();
    let (mut client, _) = Client::start_with(&[&fixture.served()], &["--max-output", &limit]);
    let result = client.call("concat", json!({"root": "project"}));
    assert_eq!(result.succeeded().1["bytes"], run.document.len());
    assert_eq!(result.size(), size);
    client.close();

    // A plan says when the `concat` of the same call would not fit.
    let (mut client, _) = Client::start_with(&[&fixture.served()], &["--max-output", "8K"]);
    let result = client.call("plan", json!({"root": "project"}));
    let (texts, _) = result.succeeded();
    assert!(
        texts[0].ends_with("this server returns at most 8192: narrow the selection first"),
        "{}",
        texts[0]
    );
    let result = client.call("plan", json!({"root": "project", "extensions": ["rs"]}));
    let (texts, _) = result.succeeded();
    assert!(
        texts[0].ends_with("this server returns at most 8192"),
        "{}",
        texts[0]
    );
    client.close();

    // The same for a plan: its answer is as large as the server counts it, and a
    // server with less room than that refuses it.
    let plan = facade(&root).plan().unwrap();
    let files = plan.expected_files().unwrap();
    let (mut client, _) = Client::start_with(&[&fixture.served()], &["--max-output", "1M"]);
    let result = client.call("plan", json!({"root": "project"}));
    let (texts, _) = result.succeeded();
    let size = answer_size(texts[0], &PlanOutput::new(&plan, &files));
    assert_eq!(result.size(), size);
    client.close();
    for limit in [size - 1, 200] {
        let limit_as_text = limit.to_string();
        let (mut client, _) =
            Client::start_with(&[&fixture.served()], &["--max-output", &limit_as_text]);
        let result = client.call("plan", json!({"root": "project"}));
        assert_eq!(result.failed("output_too_large").0["limit"], limit);
        client.close();
    }
}

/// What makes an answer large need not be the document: a project of many files
/// that are not embedded has an empty document and a long list. The limit bounds
/// the list as well.
#[test]
fn the_limit_bounds_the_list_of_the_files_as_well() {
    let fixture = Fixture::new();
    let root = fixture.served().join("images");
    fs::create_dir(&root).unwrap();
    for number in 0..300 {
        fs::write(root.join(format!("image{number:03}.png")), [0u8, 1, 2]).unwrap();
    }
    let (mut client, _) = Client::start_with(&[&fixture.served()], &["--max-output", "1K"]);

    for tool in ["concat", "plan"] {
        let result = client.call(tool, json!({"root": "images", "tree": false}));
        let (error, hint) = result.failed("output_too_large");
        assert_eq!(error["limit"], 1024, "{tool}");
        assert!(hint.is_some());
        // The failure itself is small.
        assert!(result.0.to_string().len() < 1024, "{}", result.0);
    }
    // Narrowed down, it is answered.
    let result = client.call(
        "concat",
        json!({"root": "images", "tree": false, "include": ["image000.png"]}),
    );
    let (_, summary) = result.succeeded();
    assert_eq!(summary["counts"]["skipped"], 1);
    assert!(result.size() <= 1024);
    // What a text weighs in tokens is a few numbers, whatever the limit.
    let result = client.call("count_tokens", json!({"text": "x".repeat(4096)}));
    result.succeeded();
    client.close();
}

// --- what is no call of a tool, and what a tool cannot read -----------------------

/// A request that is no call of a tool of this server is an error of the protocol.
/// Arguments a tool cannot read fail the call, with a result a model can read and
/// correct itself by.
#[test]
fn invalid_requests_and_invalid_arguments_are_told_apart() {
    let fixture = Fixture::new();
    let mut client = fixture.client();

    // The protocol answers what is not a call of a tool that is there: a tool
    // nobody knows, a call that is none, a method that is none. Which of its
    // codes it answers a malformed call with is the protocol layer's to say.
    let invalid_params = -32602;
    let method_not_found = -32601;
    let id = client.send(
        "tools/call",
        json!({"name": "delete_everything", "arguments": {}}),
    );
    let answer = client.answer(id);
    assert_eq!(answer["error"]["code"], invalid_params, "{answer}");
    for (method, params) in [
        ("tools/call", json!({"arguments": {}})),
        (
            "tools/call",
            json!({"name": "plan", "arguments": "all of it"}),
        ),
        ("files/delete", json!({})),
    ] {
        let id = client.send(method, params);
        let answer = client.answer(id);
        let code = answer["error"]["code"].as_i64();
        assert!(
            answer.get("result").is_none()
                && [Some(invalid_params), Some(method_not_found)].contains(&code),
            "{answer}"
        );
    }
    // What is no message at all is passed over.
    client.write_line("this is not JSON");
    client.request("ping", json!({}));

    // The tool answers what it cannot read as arguments.
    let unreadable = [
        (
            "plan",
            json!({"ignore_patterns": ["*.log"]}),
            "unknown field `ignore_patterns`",
        ),
        ("plan", json!({"include": "src/"}), "invalid type"),
        ("plan", json!({"format": "pdf"}), "unknown format `pdf`"),
        (
            "plan",
            json!({"count_tokens": true}),
            "unknown field `count_tokens`",
        ),
        ("concat", json!({"max_output_bytes": -1}), "invalid value"),
        ("concat", json!({"tree": "yes"}), "invalid type"),
        ("count_tokens", json!({}), "missing field `text`"),
        ("count_tokens", json!({"text": 7}), "invalid type"),
    ];
    for (tool, arguments, reason) in unreadable {
        let result = client.call(tool, arguments.clone());
        let (error, hint) = result.failed("usage");
        let message = error["message"].as_str().unwrap();
        assert!(
            message.starts_with("Invalid arguments: ") && message.contains(reason),
            "{arguments}: {message}"
        );
        assert_eq!(hint, None);
    }
    // A pattern that is no glob is one the core refuses, in its words.
    let result = client.call("plan", json!({"root": "project", "ignore": ["a["]}));
    let (error, _) = result.failed("invalid_pattern");
    assert_eq!(error["pattern"], "a[");

    // The server is still there.
    let result = client.call("plan", json!({"root": "project"}));
    assert_eq!(result.succeeded().1["counts"]["selected"], 5);
    let ended = client.close();
    assert!(ended.status.success());
    assert_eq!(ended.stderr, "");
}

// --- progress and cancellation ----------------------------------------------------

/// A project of `files` files of `lines` lines each.
fn large_project(directory: &Path, files: usize, lines: usize) -> PathBuf {
    let root = directory.join("big");
    fs::create_dir(&root).unwrap();
    let content = "a line of text that takes its time\n".repeat(lines);
    for file in 0..files {
        fs::write(root.join(format!("file{file:04}.txt")), &content).unwrap();
    }
    root
}

/// A client that asks for it is told how far a run is, before it is told the
/// result: with the token of its request, and with a number that only grows.
#[test]
fn progress_is_reported_to_a_client_that_asks_for_it() {
    let fixture = Fixture::new();
    large_project(&fixture.served(), 300, 10);
    let mut client = fixture.client();

    let id = client.send(
        "tools/call",
        json!({
            "name": "concat",
            "arguments": {"root": "big", "tree": false},
            "_meta": {"progressToken": "run-1"},
        }),
    );
    let answer = client.answer(id);
    assert_eq!(answer["result"]["isError"], false, "{answer}");

    let progress: Vec<&Value> = client
        .notifications
        .iter()
        .map(|notification| {
            assert_eq!(notification["method"], "notifications/progress");
            assert_eq!(notification["params"]["progressToken"], "run-1");
            &notification["params"]
        })
        .collect();
    assert!(!progress.is_empty(), "the first report of a run is sent");
    let steps: Vec<f64> = progress
        .iter()
        .map(|params| params["progress"].as_f64().unwrap())
        .collect();
    assert!(steps.windows(2).all(|pair| pair[0] < pair[1]), "{steps:?}");
    for params in &progress {
        assert!(params["message"]
            .as_str()
            .is_some_and(|text| !text.is_empty()));
        if let Some(total) = params["total"].as_f64() {
            assert!(params["progress"].as_f64().unwrap() <= total, "{params}");
        }
    }

    // Nobody asked: nothing is reported.
    client.notifications.clear();
    let result = client.call("concat", json!({"root": "big", "tree": false}));
    result.succeeded();
    assert!(
        client.notifications.is_empty(),
        "{:?}",
        client.notifications
    );
    let ended = client.close();
    assert!(ended.unread.is_empty(), "{:?}", ended.unread);
}

/// A request that the client cancels ends the run of the core: the server says so
/// (on standard error), answers the request with nothing, and goes on serving.
///
/// The cancellation follows the request at once, so it is there before the run has
/// come anywhere near its end: the scan of the project alone takes longer than
/// reading the next message does.
#[test]
fn a_cancelled_request_ends_its_run_and_gets_no_answer() {
    let fixture = Fixture::new();
    large_project(&fixture.served(), 400, 2000);
    let (mut client, _) = Client::start_with(&[&fixture.served()], &["--max-output", "1G"]);

    let id = client.send(
        "tools/call",
        json!({"name": "concat", "arguments": {"root": "big", "count_tokens": true}}),
    );
    client.notify(
        "notifications/cancelled",
        json!({"requestId": id, "reason": "the user changed their mind"}),
    );

    // The server goes on serving, and answers what it is asked next.
    let result = client.call("plan", json!({"root": "project"}));
    assert_eq!(result.succeeded().1["counts"]["selected"], 5);
    client.request("ping", json!({}));

    let ended = client.close();
    assert!(ended.status.success(), "{}", ended.stderr);
    assert_eq!(
        ended.stderr,
        format!("cfc-mcp: concat (request {id}) was cancelled\n")
    );
    // No answer to the request that was cancelled, then or later.
    assert!(client_never_heard_of(id, &ended.unread));
}

/// `true` if none of `messages` answers the request `id`.
fn client_never_heard_of(id: u64, messages: &[Value]) -> bool {
    messages
        .iter()
        .all(|message| message.get("id") != Some(&json!(id)))
}

/// A FIFO holds whoever opens it until somebody writes to it, which here nobody
/// does. The server opens none: not as a file of a project, not through a link,
/// not by name, not as an ignore file. It names them and goes on. (The test would
/// not end otherwise.)
#[cfg(unix)]
#[test]
fn what_is_no_file_is_not_opened() {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;

    let fixture = Fixture::new();
    let root = fixture.project();
    let fifo = |path: PathBuf| {
        let name = CString::new(path.as_os_str().as_bytes()).unwrap();
        // SAFETY: `name` ends with a NUL byte and lives longer than the call.
        assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o644) }, 0);
    };
    fifo(root.join("pipe.txt"));
    fifo(root.join("docs/.gitignore"));
    std::os::unix::fs::symlink("pipe.txt", root.join("to-pipe.txt")).unwrap();
    let mut client = fixture.client();

    for (tool, arguments) in [
        ("plan", json!({"root": "project"})),
        ("concat", json!({"root": "project"})),
        (
            "concat",
            json!({"root": "project", "content_contains": "main"}),
        ),
        (
            "concat",
            json!({"root": "project", "use_ignore_files": false}),
        ),
    ] {
        let result = client.call(tool, arguments.clone());
        let (texts, summary) = result.succeeded();
        if arguments.get("content_contains").is_none() {
            assert_eq!(
                files_where(summary, |file| file["skipped"]["reason"] == "special_file"),
                ["docs/.gitignore", "pipe.txt", "to-pipe.txt"],
                "{arguments}"
            );
        }
        assert!(!texts[0].contains("pipe.txt"), "{arguments}");
    }
    for file in ["pipe.txt", "to-pipe.txt"] {
        let result = client.call("concat", json!({"root": "project", "files": [file]}));
        result.failed("not_a_file");
    }
    let ended = client.close();
    assert!(ended.status.success(), "{}", ended.stderr);
    assert_eq!(ended.stderr, "");
}

/// A client that goes away takes the server with it, also while a tool runs:
/// nothing keeps running for nobody.
#[test]
fn the_server_ends_with_its_connection() {
    let fixture = Fixture::new();
    large_project(&fixture.served(), 400, 2000);
    let (mut client, _) = Client::start_with(&[&fixture.served()], &["--max-output", "1G"]);
    client.send(
        "tools/call",
        json!({"name": "concat", "arguments": {"root": "big", "count_tokens": true}}),
    );

    let ended = client.close();
    assert!(ended.status.success(), "{}", ended.stderr);
}

// --- the process -----------------------------------------------------------------

/// What the server says for itself goes to standard error, or, where it was asked
/// a question on the command line, is the answer to it. Nothing of that is ever a
/// message of the protocol.
#[test]
fn the_command_line_is_answered_without_serving() {
    let run = |arguments: &[&str]| {
        let output = Command::new(env!("CARGO_BIN_EXE_cfc-mcp"))
            .args(arguments)
            .stdin(Stdio::null())
            .output()
            .unwrap();
        (
            output.status.code(),
            String::from_utf8(output.stdout).unwrap(),
            String::from_utf8(output.stderr).unwrap(),
        )
    };

    let (code, stdout, stderr) = run(&["--version"]);
    assert_eq!(code, Some(0));
    assert_eq!(stdout, format!("cfc-mcp {}\n", env!("CARGO_PKG_VERSION")));
    assert_eq!(stderr, "");
    let (code, stdout, _) = run(&["--help"]);
    assert_eq!(code, Some(0));
    assert!(stdout.contains("--root <DIR>") && stdout.contains("--max-output <SIZE>"));

    // A root that cannot be served, and a command line that is none: said on
    // standard error, before anything is served.
    let (code, stdout, stderr) = run(&["--root", "no/such/directory"]);
    assert_eq!(code, Some(1));
    assert_eq!(stdout, "");
    assert!(
        stderr.starts_with("cfc-mcp: cannot serve the root no/such/directory: "),
        "{stderr}"
    );
    let (code, stdout, stderr) = run(&["--max-output", "plenty"]);
    assert_eq!(code, Some(2));
    assert_eq!(stdout, "");
    assert!(stderr.contains("--max-output"), "{stderr}");

    // A client that goes before it has said anything: the server ends, and says
    // why on standard error.
    let (code, stdout, stderr) = run(&[]);
    assert_eq!(code, Some(1));
    assert_eq!(stdout, "");
    assert!(
        stderr.starts_with("cfc-mcp: the connection could not be set up: "),
        "{stderr}"
    );
}

// --- the changed files ---------------------------------------------------------

/// The project of the fixture as a repository with one commit, and a working tree
/// in which a file was modified, one deleted and one added. `None` on a machine
/// without git.
fn changed(fixture: &Fixture) -> Option<cfc_test_support::repository::Repository> {
    let repository = cfc_test_support::repository::Repository::init(&fixture.project())?;
    repository.commit_all("first");
    repository.write("notes.txt", "main points\nand more\n");
    fs::remove_file(fixture.project().join("docs/guide.md")).unwrap();
    repository.write("src/new.rs", "fn new() {}\n");
    Some(repository)
}

/// `true` if the git of this machine is older than the server asks (2.32): a call
/// for the changed files of the project is then refused, in so many words, which
/// is all there is to test of it.
fn git_is_too_old(fixture: &Fixture) -> bool {
    if cfc_test_support::repository::version() >= Some((2, 32)) {
        return false;
    }
    let (mut client, _) = Client::start_with(&[&fixture.served()], &["--git"]);
    let called = client.call("plan", json!({"root": "project", "changed": true}));
    let (error, _) = called.failed("git");
    assert!(
        error["message"]
            .as_str()
            .unwrap()
            .contains("or newer is needed"),
        "{error}"
    );
    true
}

/// The files of a result with what became of each.
fn changes(result: &Value) -> Vec<String> {
    result["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|file| {
            format!(
                "{} {}",
                file["change"]["kind"].as_str().unwrap(),
                file["relative_path"].as_str().unwrap()
            )
        })
        .collect()
}

#[test]
fn the_changed_files_are_told_as_git_tells_them() {
    let fixture = Fixture::new();
    if changed(&fixture).is_none() || git_is_too_old(&fixture) {
        return;
    }
    let project = fixture.project();
    let (mut client, introduction) = Client::start_with(&[&fixture.served()], &["--git"]);
    assert!(introduction["instructions"]
        .as_str()
        .unwrap()
        .contains("this server was started with --git"));
    let expected = [
        "deleted docs/guide.md",
        "modified notes.txt",
        "untracked src/new.rs",
    ];

    let planned = client.call("plan", json!({"root": "project", "changed": true}));
    let (_, plan) = planned.succeeded();
    assert_eq!(changes(plan), expected);
    assert_eq!(plan["files"][0]["skipped"], json!({"reason": "deleted"}));
    assert_eq!(plan["counts"], json!({"selected": 2, "left_out": 1}));
    // The tree of such a call is that of the changed files, unless the call asks
    // for that of the project.
    let called = client.call("concat", json!({"root": "project", "changed": true}));
    assert!(!called.succeeded().0[0].contains("logo.png"));
    let called = client.call(
        "concat",
        json!({"root": "project", "changed": true, "tree_scope": "project"}),
    );
    assert!(called.succeeded().0[0].contains("logo.png"));

    // The document is that of the facade for the same options, in every format.
    for format in Format::ALL {
        let arguments = json!({
            "root": "project",
            "changed": true,
            "diff": true,
            "tree": false,
            "format": format.name(),
        });
        let called = client.call("concat", arguments);
        let (texts, result) = called.succeeded();
        let of_the_facade = facade(&project)
            .changed(cfc_core::ChangedFiles::in_working_tree().with_diff(true))
            .format(*format)
            .tree(false)
            .run()
            .unwrap();
        assert_eq!(texts, [of_the_facade.document.as_str()], "{format}");
        assert!(texts[0].contains("+and more\n"), "{}", texts[0]);
        assert!(texts[0].contains("-# Guide\n"), "{}", texts[0]);
        assert_eq!(changes(result), expected);
    }

    // A project below the root of its repository, which the server serves.
    let called = client.call("plan", json!({"root": "project/src", "changed": true}));
    assert_eq!(changes(called.succeeded().1), ["untracked new.rs"]);
    let called = client.call(
        "plan",
        json!({"root": "project", "changed": true, "since": "HEAD", "extensions": ["txt"]}),
    );
    assert_eq!(changes(called.succeeded().1), ["modified notes.txt"]);

    // What names no commit, and what would be an option of git.
    for revision in ["nope", "-x", "--output=written.txt"] {
        let called = client.call(
            "concat",
            json!({"root": "project", "changed": true, "since": revision, "diff": true}),
        );
        let (_, hint) = called.failed("invalid_revision");
        assert!(hint.is_some_and(|hint| hint.contains("`since`")));
    }
    assert!(!project.join("written.txt").exists());
    // The revision and the diff are about the changed files.
    for arguments in [json!({"since": "HEAD"}), json!({"diff": true})] {
        let called = client.call("plan", arguments);
        let (error, _) = called.failed("usage");
        assert!(error["message"]
            .as_str()
            .unwrap()
            .contains("needs `changed`"));
    }
    // A directory in no repository the server serves.
    let called = client.call("plan", json!({"changed": true}));
    let (error, hint) = called.failed("git");
    assert!(
        error["message"]
            .as_str()
            .unwrap()
            .starts_with("Not in a git repository that begins where this run may read"),
        "{error}"
    );
    assert!(hint.is_some_and(|hint| hint.contains("`changed` asks git")));
}

/// The server does not look for a repository above what it serves, and one that
/// was not told to run git runs none.
#[test]
fn git_is_asked_only_where_the_server_reads_and_only_if_it_may() {
    let fixture = Fixture::new();
    if changed(&fixture).is_none() || git_is_too_old(&fixture) {
        return;
    }
    // The repository begins above the served directory.
    let (mut client, _) = Client::start_with(&[&fixture.project().join("src")], &["--git"]);
    let called = client.call("plan", json!({"changed": true}));
    let (error, _) = called.failed("git");
    assert!(error["path"].as_str().unwrap().ends_with("src"), "{error}");
    // Without the argument the call is what it was.
    let called = client.call("plan", json!({}));
    assert_eq!(called.succeeded().1["counts"]["selected"], 3);
    drop(client);

    // A server as it is started unless it is told otherwise: it runs no program,
    // says so, and tells a call that asks for the changes what would take.
    let (mut client, introduction) = Client::start_with(&[&fixture.served()], &[]);
    assert!(introduction["instructions"]
        .as_str()
        .unwrap()
        .contains("was not started with --git"));
    let hook = fixture.project().join(".git/hooks/post-index-change");
    fs::create_dir_all(hook.parent().unwrap()).unwrap();
    fs::write(&hook, "#!/bin/sh\necho ran > .git/hook-ran\n").unwrap();
    for tool in ["plan", "concat"] {
        for arguments in [
            json!({"root": "project", "changed": true}),
            json!({"root": "project", "changed": true, "since": "HEAD", "diff": true}),
        ] {
            let called = client.call(tool, arguments);
            let (error, _) = called.failed("usage");
            assert!(
                error["message"].as_str().unwrap().contains("cfc-mcp --git"),
                "{error}"
            );
        }
    }
    assert!(!fixture.project().join(".git/hook-ran").exists());
    let called = client.call("plan", json!({"root": "project"}));
    assert!(called.succeeded().1["files"].as_array().unwrap().len() > 3);
}

/// A repository can say that what it lacks is to be fetched, name a transport of
/// its own for that and allow it; a transport is a program (`git-remote-<name>`,
/// wherever one of that name is found). The server lets git start none.
#[cfg(unix)]
#[test]
fn no_transport_of_a_repository_is_run() {
    use std::os::unix::fs::PermissionsExt;
    let fixture = Fixture::new();
    let Some(repository) = changed(&fixture) else {
        return;
    };
    if git_is_too_old(&fixture) {
        return;
    }
    let project = fixture.project();
    // A program for the transport `foo`, where programs are found.
    let programs = fixture.base.join("programs");
    let marker = fixture.base.join("transport-ran");
    fs::create_dir(&programs).unwrap();
    let helper = programs.join("git-remote-foo");
    fs::write(
        &helper,
        format!("#!/bin/sh\necho ran > {}\n", marker.display()),
    )
    .unwrap();
    fs::set_permissions(&helper, fs::Permissions::from_mode(0o755)).unwrap();
    // What the changed file is to be compared with is gone, and to be fetched.
    let blob = repository.git(&["rev-parse", "HEAD:notes.txt"]);
    let blob = blob.trim();
    for (setting, value) in [
        ("core.repositoryformatversion", "1"),
        ("extensions.partialClone", "origin"),
        ("remote.origin.url", "foo::anywhere"),
        ("remote.origin.promisor", "true"),
        ("remote.origin.partialclonefilter", "blob:none"),
        ("protocol.foo.allow", "always"),
    ] {
        repository.git(&["config", setting, value]);
    }
    fs::remove_file(
        project
            .join(".git/objects")
            .join(&blob[..2])
            .join(&blob[2..]),
    )
    .unwrap();

    let mut path = programs.clone().into_os_string();
    path.push(":");
    path.push(std::env::var_os("PATH").unwrap_or_default());
    PATH_OF_THE_NEXT_SERVER.with(|next| *next.borrow_mut() = Some(path));
    let (mut client, _) = Client::start_with(&[&fixture.served()], &["--git"]);
    for arguments in [
        json!({"root": "project", "changed": true}),
        json!({"root": "project", "changed": true, "diff": true}),
    ] {
        // Whatever git makes of the missing object: it does not go and get it.
        for tool in ["plan", "concat"] {
            let _ = client.call(tool, arguments.clone());
        }
        assert!(!marker.exists(), "a transport was run");
    }
}

// --- a budget of tokens --------------------------------------------------------

/// The tokens of `text`, as the core counts them.
fn tokens_of(text: &str) -> u64 {
    cfc_core::token_counter::count_tokens(text, &cfc_core::CancellationToken::new()).unwrap() as u64
}

/// `token_budget` is the budget of the facade, for `plan` and for `concat` alike:
/// the document of the files that fit, with the tree of the selection unless
/// another is asked for, and what did not fit named with its reason.
#[test]
fn a_budget_of_tokens_is_that_of_the_facade() {
    let fixture = Fixture::new();
    let root = fixture.project();
    fs::write(root.join("Cargo.lock"), "version = 4\n".repeat(40)).unwrap();
    let mut client = fixture.client();
    let of_the_selection = || facade(&root).tree_scope(TreeScope::Selection);
    let whole = of_the_selection().run().unwrap();
    let all = tokens_of(&whole.document);
    let expected = of_the_selection().token_budget(all - 1).run().unwrap();
    let used = tokens_of(&expected.document);
    assert!(used < all);

    let result = client.call(
        "concat",
        json!({"root": "project", "token_budget": all - 1}),
    );
    let (texts, summary) = result.succeeded();
    assert_eq!(texts[0], expected.document);
    assert_eq!(summary["token_budget"], all - 1);
    assert_eq!(
        summary["tokens"],
        json!({"encoding": "cl100k_base", "count": used})
    );
    assert_eq!(
        files_where(summary, |file| file["skipped"]["reason"] == "over_budget"),
        ["Cargo.lock"]
    );
    assert_eq!(embedded(summary).len(), 5);
    // Counted on request as well: the count is the one of the run.
    let counted = client.call(
        "concat",
        json!({"root": "project", "token_budget": all - 1, "count_tokens": true}),
    );
    assert_eq!(counted.succeeded().1["tokens"], summary["tokens"]);

    // The plan of that call: the same files, the tokens and the size of its
    // document.
    let result = client.call("plan", json!({"root": "project", "token_budget": all - 1}));
    let (texts, plan) = result.succeeded();
    assert_eq!(plan["files"], summary["files"]);
    assert_eq!(plan["tokens"], summary["tokens"]);
    assert_eq!(plan["token_budget"], all - 1);
    assert_eq!(plan["estimated_bytes"], expected.document.len());
    assert_eq!(plan["counts"], json!({"selected": 5, "left_out": 2}));
    assert!(
        texts[0].contains(&format!(
            "{used} tokens (cl100k_base) of a budget of {}, 1 files over the budget",
            all - 1
        )),
        "{}",
        texts[0]
    );

    // Room for everything: the document of a call without a budget and with the
    // tree of the selection. The tree of the project, if it is asked for.
    let result = client.call(
        "concat",
        json!({"root": "project", "token_budget": 100_000}),
    );
    assert_eq!(result.succeeded().0[0], whole.document);
    let result = client.call(
        "concat",
        json!({"root": "project", "token_budget": 100_000, "tree_scope": "project"}),
    );
    let of_the_project = facade(&root).run().unwrap();
    assert_eq!(result.succeeded().0[0], of_the_project.document);
    // A call without a budget says nothing about one.
    let result = client.call("concat", json!({"root": "project"}));
    let summary = result.succeeded().1;
    assert!(summary.get("token_budget").is_none() && summary["tokens"].is_null());
    let result = client.call("plan", json!({"root": "project"}));
    let plan = result.succeeded().1;
    assert!(plan.get("token_budget").is_none() && plan.get("tokens").is_none());

    // A budget the document does not fit without a file, and one that is none.
    let none = of_the_selection().only_files([""; 0]).run().unwrap();
    let needed = tokens_of(&none.document);
    for tool in ["plan", "concat"] {
        let result = client.call(tool, json!({"root": "project", "token_budget": needed - 1}));
        let (error, hint) = result.failed("token_budget_too_small");
        assert_eq!(error["token_budget"], needed - 1);
        assert_eq!(error["tokens_needed"], needed);
        assert!(hint.is_some_and(|hint| hint.contains("tokens_needed")));
        client
            .call(tool, json!({"root": "project", "token_budget": "many"}))
            .failed("usage");
        client
            .call(tool, json!({"root": "project", "token_budget": -1}))
            .failed("usage");
    }
    let result = client.call("concat", json!({"root": "project", "token_budget": needed}));
    assert_eq!(result.succeeded().0[0], none.document);
}
