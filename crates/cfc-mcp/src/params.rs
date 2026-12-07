//! The arguments of the tools, and how they become the options of a run.
//!
//! The descriptions here are what a tool list shows: a model decides by them alone
//! what to pass. Nothing here decides anything about files: an argument becomes
//! the option of [`RunOptions`] that it names, after the paths among them have
//! passed [`AllowedRoots`].
//!
//! An argument a tool does not know is refused, not passed over: a misspelled
//! filter would otherwise select the whole project without a word. Arguments that
//! cannot be read fail the call like anything else that fails it, with an error of
//! the kind `usage` in the result of the tool ([`read`]): that is where the
//! protocol wants a model to find what it can correct itself. (A request that is
//! no call of a tool of this server is an error of the protocol, and the
//! protocol's to answer.)

use crate::roots::AllowedRoots;
use cfc_core::{Format, Header, TreeScope};
use cfc_interface::error::Failure;
use cfc_interface::options::{changed_files, tree_scope, Narrowed, RunOptions};
use rmcp::model::JsonObject;
use rmcp::schemars::{json_schema, JsonSchema, Schema, SchemaGenerator};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer};
use serde_json::Value;
use std::borrow::Cow;

/// The arguments of a tool call, read as the arguments `T` of the tool.
pub fn read<T: DeserializeOwned>(arguments: JsonObject) -> Result<T, Failure> {
    serde_json::from_value(Value::Object(arguments))
        .map_err(|error| Failure::usage(format!("Invalid arguments: {error}")))
}

/// The default of an argument that is on unless it is switched off.
fn on() -> bool {
    true
}

/// Defines the arguments of a tool that works on a selection of the files of a
/// project: the arguments every such tool takes, followed by the ones of its own.
/// (They are fields of one struct, not a struct within one, because unknown
/// arguments are refused, which serde does not do across flattened structs.)
macro_rules! selection_params {
    (
        $(#[$meta:meta])*
        pub struct $name:ident {
            $($(#[$own_meta:meta])* pub $own:ident: $own_type:ty,)*
        }
    ) => {
        $(#[$meta])*
        #[derive(Debug, Deserialize, JsonSchema)]
        #[serde(deny_unknown_fields)]
        #[schemars(crate = "rmcp::schemars")]
        pub struct $name {
            /// The project directory: an absolute path, or one relative to the
            /// first directory the server serves. It has to lie inside one of the
            /// directories the server serves (the server instructions name them).
            /// Default: the first of them.
            #[serde(default)]
            pub root: Option<String>,

            /// Take only files these patterns match. gitignore syntax, anchored at
            /// the root: `src/` (everything below src), `*.rs`, `/docs/*.md`,
            /// `!*_test.rs` (takes back what another pattern took). Default: every
            /// file is a candidate.
            #[serde(default)]
            pub include: Vec<String>,

            /// Leave out what these patterns match (gitignore syntax), on top of the
            /// project's .gitignore files: such entries are neither embedded nor
            /// shown in the directory tree. Example: `["target/", "*.lock"]`.
            #[serde(default)]
            pub ignore: Vec<String>,

            /// Take only files with one of these extensions, written `rs` or `.rs`.
            #[serde(default)]
            pub extensions: Vec<String>,

            /// Take only files whose name contains this text.
            #[serde(default)]
            pub name_contains: Option<String>,

            /// Take only files whose content contains this text (plain text, not a
            /// regular expression). This reads the files.
            #[serde(default)]
            pub content_contains: Option<String>,

            /// Whether `name_contains` and `content_contains` tell upper case from
            /// lower case.
            #[serde(default)]
            pub case_sensitive: bool,

            /// Whether .gitignore and .ignore files decide what is listed: those
            /// of the project and, where it lies below the root of its git
            /// repository, those of the directories above it (as far as the server
            /// serves them). With
            /// `false` everything on disk is, build directories included. The
            /// content of `.git` is never listed.
            #[serde(default = "on")]
            pub use_ignore_files: bool,

            /// Take only these files and the files below these directories: paths
            /// relative to `root` with `/` between the names (the `relative_path`
            /// of a plan), or absolute paths below `root`. A directory stands for
            /// the files below it that would be taken without this argument (the
            /// ignore rules apply in it); one that is itself hidden by an ignore
            /// rule stands for none and is reported (`skipped.reason`: `ignored`).
            /// A file named here is taken even if an ignore rule hides it; what
            /// lies in `.git` is not read, named or not, and is reported
            /// (`vcs_metadata`). The other filters still apply. Default: every file is a candidate.
            #[serde(default)]
            pub files: Option<Vec<String>>,

            /// Take only files that have changed, as git tells them: what differs
            /// from the last commit in the working tree (staged or not), and new
            /// files git has not been told about and does not ignore. For a review
            /// of the work at hand. The result says what became of each file
            /// (`change.kind`: `added`, `modified`, `renamed` with `change.from`,
            /// `untracked`, or `deleted`, which has no content and is reported
            /// with `skipped.reason`: `deleted`), and the document lists the
            /// changes. The other filters still apply. `root` has to lie in a git
            /// repository that begins inside the directories the server serves.
            /// Only on a server that was started with `--git` (the server
            /// instructions say whether it was): the server runs git for this.
            #[serde(default)]
            pub changed: bool,

            /// With `changed`: tell the changes from this revision instead of the
            /// last commit: a tag, a branch or a commit (`v1.2.0`, `main`,
            /// `HEAD~3`). The changes are what the work has changed since it left
            /// that revision, committed or not (for a branch: since the merge base
            /// with it).
            #[serde(default)]
            pub since: Option<String>,

            /// With `changed`: show how the files have changed as well, as a
            /// unified diff in the document (after the list of the changes; the
            /// files follow as they are now). Deleted files are part of it; files
            /// git has not been told about have nothing to be compared with. The
            /// size a `plan` estimates does not include the diff.
            #[serde(default)]
            pub diff: bool,

            /// Leave out files larger than this many bytes. Default: 20 MiB.
            #[serde(default)]
            pub max_file_size: Option<u64>,

            /// The layout of the document: `plain` (the default: each file under a
            /// line with its path), `markdown` (a heading and a fenced code block
            /// per file) or `xml` (a `<file path="...">` element per file).
            #[serde(default)]
            pub format: FormatParam,

            /// Whether the document begins with a directory tree.
            #[serde(default = "on")]
            pub tree: bool,

            /// What the directory tree shows: `project` (every entry of the
            /// project, whatever is selected, so the tree is as large as the
            /// project) or `selection` (only the files of the document and the
            /// directories that lead to them). Default: `project`, and `selection`
            /// with `changed` or `token_budget`. Ask for `selection` when you name
            /// a few files of a large project.
            #[serde(default)]
            pub tree_scope: TreeScopeParam,

            /// Hide what these patterns match (gitignore syntax) from the directory
            /// tree, and from the tree only: a file they match is still embedded.
            #[serde(default)]
            pub tree_ignore: Vec<String>,

            /// Whether directories without files are left out of the directory tree.
            #[serde(default)]
            pub prune_empty_dirs: bool,

            /// Whether a binary file gets a block with a marker in the document
            /// instead of being left out of it.
            #[serde(default)]
            pub binary_markers: bool,

            /// Whether the files are headed by their full paths instead of paths
            /// that begin with the name of the project directory.
            #[serde(default)]
            pub absolute_paths: bool,

            /// Whether the document begins with a line that names the time it was
            /// generated at. Off by default, so that the same project gives the same
            /// document.
            #[serde(default)]
            pub header: bool,

            /// Make the document of the files that fit into this many tokens
            /// (cl100k_base), with everything else it holds: the tree, the list
            /// of the changes and their diff, the header. Pass what your context
            /// has room for. The selected files are offered a place in this
            /// order, and each is taken if the document with it still fits (one
            /// that does not fit is passed over and the next is tried): files
            /// named in `files` first; then the README and the manifests of the
            /// project (`package.json`, `Cargo.toml`, `pyproject.toml` and the
            /// like, on the level nearest to the root that has one); lock files,
            /// minified and generated files, snapshots, data and logs (`*.lock`,
            /// `*.min.js`, `*.js.map`, `*.pb.go`, `*.csv`, `vendor/`,
            /// `node_modules/`, `dist/` and the like) last; in between, files
            /// nearer to the root before deeper ones, smaller before larger
            /// ones, and by path. The run holds about as much text in memory as
            /// the budget allows. A file that did not fit is reported
            /// (`skipped.reason`: `over_budget`) and has no block. The result
            /// names the tokens of the document (`tokens`) and the budget
            /// (`token_budget`). Fails with the error kind
            /// `token_budget_too_small` if not even the document without a file
            /// fits. Default: no budget.
            #[serde(default)]
            pub token_budget: Option<u64>,

            $($(#[$own_meta])* pub $own: $own_type,)*
        }

        impl $name {
            /// The run these arguments describe, with the paths among them resolved
            /// and checked against the directories the server serves (`roots`). A
            /// run of this server keeps to its project: it reads no link that leads
            /// out of it. The ignore files above the project it reads where the
            /// server may read: inside the roots.
            pub fn run_options(&self, roots: &AllowedRoots) -> Result<RunOptions, Failure> {
                let root = roots.project(self.root.as_deref())?;
                let files = match &self.files {
                    Some(files) => Some(roots.files(&root, files)?),
                    None => None,
                };
                Ok({
 let mut options = RunOptions::new(root);
options.format = self.format.0;
options.ignore = self.ignore.clone();
options.ignore_files = self.use_ignore_files;
options.keep_to_project = true;
options.parent_ignore_files_within = Some(roots.boundary().clone());
options.include = self.include.clone();
options.files = files;
options.changed = changed_files(self.changed, self.since.as_deref(), self.diff)?;
options.extensions = self.extensions.clone();
options.name_contains = self.name_contains.clone();
options.content_contains = self.content_contains.clone();
options.case_sensitive = self.case_sensitive;
options.max_file_size = self.max_file_size;
options.binary_markers = self.binary_markers;
options.tree = self.tree;
options.tree_scope = tree_scope(
                        self.tree_scope.0,
                        Narrowed {
                            to_changed_files: self.changed,
                            to_token_budget: self.token_budget.is_some(),
                        },
                    );
options.token_budget = self.token_budget;
options.tree_ignore = self.tree_ignore.clone();
options.prune_empty_dirs = self.prune_empty_dirs;
options.relative_paths = !self.absolute_paths;
options.header = match self.header {
                        true => Header::Now,
                        false => Header::None,
                    };
options.max_output = None;
options
})
            }
        }
    };
}

selection_params! {
    /// The arguments of the tool `plan`.
    pub struct PlanParams {}
}

selection_params! {
    /// The arguments of the tool `concat`.
    pub struct ConcatParams {
        /// Whether the tokens of the document are counted (cl100k_base) and
        /// reported in the summary of the run.
        #[serde(default)]
        pub count_tokens: bool,

        /// Refuse to generate a document larger than this many bytes (error kind
        /// `output_too_large`). The limit of the server, which the server
        /// instructions name, is the default and the most that can be asked for.
        #[serde(default)]
        pub max_output_bytes: Option<u64>,
    }
}

/// The arguments of the tool `count_tokens`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(crate = "rmcp::schemars")]
pub struct CountTokensParams {
    /// The text whose tokens are counted.
    pub text: String,
}

/// A layout of the document, by the names the core gives its formats: what the core
/// reads is what is accepted, and what it lists is what the schema names.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FormatParam(pub Format);

impl<'de> Deserialize<'de> for FormatParam {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let name = String::deserialize(deserializer)?;
        name.parse().map(Self).map_err(serde::de::Error::custom)
    }
}

impl JsonSchema for FormatParam {
    fn schema_name() -> Cow<'static, str> {
        "Format".into()
    }

    fn inline_schema() -> bool {
        true
    }

    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        let names: Vec<&str> = Format::ALL.iter().map(|format| format.name()).collect();
        json_schema!({
            "type": "string",
            "enum": names,
            "default": Format::default().name(),
        })
    }
}

/// What the directory tree shows, by the names the core gives the scopes: what the
/// core reads is what is accepted, and what it lists is what the schema names.
/// `None` if the call does not say: what the tree shows then depends on the call
/// (`cfc_interface::options::tree_scope`), so the schema names no default.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TreeScopeParam(pub Option<TreeScope>);

impl<'de> Deserialize<'de> for TreeScopeParam {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let name = String::deserialize(deserializer)?;
        name.parse()
            .map(|scope| Self(Some(scope)))
            .map_err(serde::de::Error::custom)
    }
}

impl JsonSchema for TreeScopeParam {
    fn schema_name() -> Cow<'static, str> {
        "TreeScope".into()
    }

    fn inline_schema() -> bool {
        true
    }

    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        let names: Vec<&str> = TreeScope::ALL.iter().map(|scope| scope.name()).collect();
        json_schema!({
            "type": "string",
            "enum": names,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cfc_interface::error::ErrorKind;
    use serde_json::{from_value, json};

    /// The arguments of a call as the protocol hands them over.
    fn object(arguments: Value) -> JsonObject {
        match arguments {
            Value::Object(object) => object,
            other => panic!("{other} is no object"),
        }
    }

    #[test]
    fn arguments_that_cannot_be_read_are_a_failure_of_the_kind_usage() {
        let plan: PlanParams = read(object(json!({"extensions": ["rs"]}))).unwrap();
        assert_eq!(plan.extensions, ["rs"]);

        let error = read::<PlanParams>(object(json!({"extension": "rs"}))).unwrap_err();
        assert_eq!(error.kind, ErrorKind::Usage);
        assert!(
            error
                .message
                .starts_with("Invalid arguments: unknown field `extension`, expected one of"),
            "{}",
            error.message
        );
        let error = read::<CountTokensParams>(JsonObject::new()).unwrap_err();
        assert_eq!(error.message, "Invalid arguments: missing field `text`");
    }

    /// An argument that says `null` is one that was left out.
    #[test]
    fn an_argument_that_is_null_is_one_that_was_left_out() {
        let (_dir, _, roots) = served();
        let said: ConcatParams = from_value(json!({
            "root": null,
            "files": null,
            "name_contains": null,
            "content_contains": null,
            "since": null,
            "max_file_size": null,
            "token_budget": null,
            "max_output_bytes": null,
        }))
        .unwrap();
        let left_out: ConcatParams = from_value(json!({})).unwrap();
        assert_eq!(
            said.run_options(&roots).unwrap(),
            left_out.run_options(&roots).unwrap()
        );
        assert_eq!(said.max_output_bytes, None);
    }

    use std::fs;
    use std::path::PathBuf;

    /// A project in a directory the server serves, and the directory resolved.
    fn served() -> (tempfile::TempDir, PathBuf, AllowedRoots) {
        let dir = tempfile::tempdir().unwrap();
        let base = dunce::canonicalize(dir.path()).unwrap();
        fs::create_dir_all(base.join("allowed/project/src")).unwrap();
        fs::write(base.join("allowed/project/src/main.rs"), "fn main() {}\n").unwrap();
        fs::create_dir(base.join("outside")).unwrap();
        let roots = AllowedRoots::new(&[base.join("allowed")]).unwrap();
        (dir, base, roots)
    }

    /// A call that names nothing is a run over the first root with the defaults
    /// of the facade, apart from what a server does differently: no header, no
    /// link out of the project, and the ignore files above the project read where
    /// the server serves.
    #[test]
    fn a_call_without_arguments_is_a_run_with_the_defaults() {
        let (_dir, base, roots) = served();
        let plan: PlanParams = from_value(json!({})).unwrap();
        let expected = {
            let mut options = RunOptions::new(base.join("allowed"));
            options.keep_to_project = true;
            options.parent_ignore_files_within = Some(roots.boundary().clone());
            options.header = Header::None;
            options
        };
        assert_eq!(plan.run_options(&roots).unwrap(), expected);

        let concat: ConcatParams = from_value(json!({})).unwrap();
        assert_eq!(concat.run_options(&roots).unwrap(), expected);
        assert!(!concat.count_tokens && concat.max_output_bytes.is_none());
    }

    #[test]
    fn every_argument_becomes_the_option_it_names() {
        let (_dir, base, roots) = served();
        let arguments = json!({
            "root": "project",
            "include": ["src/"],
            "ignore": ["*.log"],
            "extensions": ["rs"],
            "name_contains": "main",
            "content_contains": "fn",
            "case_sensitive": true,
            "use_ignore_files": false,
            "files": ["src/main.rs"],
            "changed": true,
            "since": "v1",
            "diff": true,
            "max_file_size": 1024,
            "format": "xml",
            "tree": false,
            "tree_scope": "selection",
            "tree_ignore": ["docs/"],
            "prune_empty_dirs": true,
            "binary_markers": true,
            "absolute_paths": true,
            "header": true,
            "token_budget": 20000,
        });
        let expected = {
            let mut options = RunOptions::new(base.join("allowed/project"));
            options.format = Format::Xml;
            options.ignore = vec!["*.log".to_string()];
            options.ignore_files = false;
            options.keep_to_project = true;
            options.parent_ignore_files_within = Some(roots.boundary().clone());
            options.include = vec!["src/".to_string()];
            options.files = Some(vec![PathBuf::from("src/main.rs")]);
            options.changed = Some(
                cfc_core::ChangedFiles::in_working_tree()
                    .since("v1")
                    .with_diff(true),
            );
            options.extensions = vec!["rs".to_string()];
            options.name_contains = Some("main".to_string());
            options.content_contains = Some("fn".to_string());
            options.case_sensitive = true;
            options.max_file_size = Some(1024);
            options.binary_markers = true;
            options.tree = false;
            options.tree_scope = TreeScope::Selection;
            options.tree_ignore = vec!["docs/".to_string()];
            options.prune_empty_dirs = true;
            options.relative_paths = false;
            options.header = Header::Now;
            options.max_output = None;
            options.token_budget = Some(20_000);
            options
        };
        let plan: PlanParams = from_value(arguments.clone()).unwrap();
        assert_eq!(plan.run_options(&roots).unwrap(), expected);

        let mut arguments = arguments;
        arguments["count_tokens"] = json!(true);
        arguments["max_output_bytes"] = json!(4096);
        let concat: ConcatParams = from_value(arguments).unwrap();
        assert_eq!(concat.run_options(&roots).unwrap(), expected);
        assert!(concat.count_tokens);
        assert_eq!(concat.max_output_bytes, Some(4096));
    }

    #[test]
    fn what_a_tool_does_not_know_is_refused() {
        let refused = |arguments: Value| {
            let plan = from_value::<PlanParams>(arguments.clone()).map(|_| ());
            let concat = from_value::<ConcatParams>(arguments).map(|_| ());
            (
                plan.unwrap_err().to_string(),
                concat.unwrap_err().to_string(),
            )
        };
        // A misspelled filter, a value of another type, a format nobody knows.
        let (plan, concat) = refused(json!({"ignore_patterns": ["*.log"]}));
        assert!(plan.contains("unknown field `ignore_patterns`"), "{plan}");
        assert!(
            concat.contains("unknown field `ignore_patterns`"),
            "{concat}"
        );
        let (plan, _) = refused(json!({"include": "src/"}));
        assert!(plan.contains("invalid type"), "{plan}");
        let (plan, _) = refused(json!({"format": "pdf"}));
        assert!(plan.contains("plain markdown xml"), "{plan}");
        let (plan, _) = refused(json!({"max_file_size": -1}));
        assert!(plan.contains("invalid value"), "{plan}");

        // The arguments of `concat` are none of `plan`.
        let of_concat = from_value::<PlanParams>(json!({"count_tokens": true}));
        assert!(of_concat.is_err());
        assert!(from_value::<CountTokensParams>(json!({})).is_err());
        assert!(from_value::<CountTokensParams>(json!({"text": "a", "more": 1})).is_err());
    }

    /// What says something about the changed files needs them: asked for without
    /// them, it is a mistake the caller is told.
    #[test]
    fn the_revision_and_the_diff_need_the_changed_files() {
        let (_dir, _, roots) = served();
        for arguments in [json!({"since": "main"}), json!({"diff": true})] {
            let plan: PlanParams = from_value(arguments.clone()).unwrap();
            let error = plan.run_options(&roots).unwrap_err();
            assert_eq!(error.kind, ErrorKind::Usage, "{arguments}");
            assert!(
                error.message.contains("needs `changed`"),
                "{}",
                error.message
            );
        }
        let plan: PlanParams = from_value(json!({"changed": true})).unwrap();
        let options = plan.run_options(&roots).unwrap();
        assert_eq!(
            options.changed,
            Some(cfc_core::ChangedFiles::in_working_tree())
        );
        // The tree of such a run is that of the selection, unless the call says
        // otherwise.
        assert_eq!(options.tree_scope, TreeScope::Selection);
        let plan: PlanParams =
            from_value(json!({"changed": true, "tree_scope": "project"})).unwrap();
        assert_eq!(
            plan.run_options(&roots).unwrap().tree_scope,
            TreeScope::Project
        );
    }

    #[test]
    fn a_format_is_read_by_the_names_of_the_core() {
        for format in Format::ALL {
            let read: FormatParam = from_value(json!(format.name())).unwrap();
            assert_eq!(read.0, *format);
        }
        assert_eq!(FormatParam::default().0, Format::default());
        let schema = serde_json::to_value(rmcp::schemars::schema_for!(FormatParam)).unwrap();
        assert_eq!(schema["enum"], json!(["plain", "markdown", "xml"]));
        assert_eq!(schema["default"], "plain");
    }

    /// The paths of a call are checked before anything is run.
    #[test]
    fn a_path_outside_the_roots_fails_the_call() {
        let (_dir, base, roots) = served();
        let outside = base.join("outside");
        for arguments in [
            json!({"root": outside}),
            json!({"root": ".."}),
            json!({"root": "project", "files": ["../../outside/x.txt"]}),
            json!({"files": [outside.join("x.txt")]}),
        ] {
            let plan: PlanParams = from_value(arguments.clone()).unwrap();
            let error = plan.run_options(&roots).unwrap_err();
            assert_eq!(error.kind, ErrorKind::OutsideProject, "{arguments}");
            let concat: ConcatParams = from_value(arguments).unwrap();
            let error = concat.run_options(&roots).unwrap_err();
            assert_eq!(error.kind, ErrorKind::OutsideProject);
        }
    }
}
