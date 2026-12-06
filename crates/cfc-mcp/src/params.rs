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
use cfc_core::{Format, Header};
use cfc_interface::error::Failure;
use cfc_interface::options::RunOptions;
use rmcp::handler::server::common::schema_for_input;
use rmcp::model::JsonObject;
use rmcp::schemars::{json_schema, JsonSchema, Schema, SchemaGenerator};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer};
use serde_json::Value;
use std::borrow::Cow;
use std::sync::Arc;

/// The arguments of a tool call, read as the arguments `T` of the tool.
pub fn read<T: DeserializeOwned>(arguments: JsonObject) -> Result<T, Failure> {
    serde_json::from_value(Value::Object(arguments))
        .map_err(|error| Failure::usage(format!("Invalid arguments: {error}")))
}

/// The schema of the arguments `T`, as the list of the tools shows it: the one
/// their types and their descriptions give, said the way a client and the model
/// behind it read it most easily.
///
/// - An argument that may be left out is one of its type, not "of its type or
///   null": the plain form is what every client passes on to its model as it is. (A
///   call that says `null` for such an argument is read all the same.)
/// - A description is one line per paragraph, however its source is wrapped.
pub fn schema<T: JsonSchema + 'static>() -> Arc<JsonObject> {
    // Arguments are a struct with named fields, which is the object the protocol
    // asks for; if they ever are not, no tool list is one worth serving.
    let derived = schema_for_input::<T>().unwrap_or_else(|error| {
        panic!(
            "the arguments {} have no schema of an object: {error}",
            std::any::type_name::<T>()
        )
    });
    let mut schema = JsonObject::clone(&derived);
    if let Some(Value::Object(properties)) = schema.get_mut("properties") {
        for property in properties.values_mut() {
            if let Value::Object(property) = property {
                plain(property);
            }
        }
    }
    Arc::new(schema)
}

/// Says the schema of one argument the plain way, see [`schema`].
fn plain(property: &mut JsonObject) {
    if let Some(kind) = property.get_mut("type") {
        if let Value::Array(types) = kind {
            types.retain(|name| name != "null");
            if let [only] = types.as_slice() {
                *kind = only.clone();
            }
        }
    }
    if property.get("default") == Some(&Value::Null) {
        property.remove("default");
    }
    if let Some(Value::String(description)) = property.get_mut("description") {
        let paragraphs: Vec<String> = description
            .split("\n\n")
            .map(|paragraph| paragraph.split_whitespace().collect::<Vec<_>>().join(" "))
            .collect();
        *description = paragraphs.join("\n\n");
    }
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

            /// Whether .gitignore and .ignore files decide what is listed. With
            /// `false` everything on disk is, build directories and the content of
            /// `.git` included.
            #[serde(default = "on")]
            pub use_ignore_files: bool,

            /// Take only these files: paths relative to `root` with `/` between the
            /// names (the `relative_path` of a plan), or absolute paths below
            /// `root`. A file named here is taken even if an ignore rule hides it;
            /// the other filters still apply. Default: every file is a candidate.
            #[serde(default)]
            pub files: Option<Vec<String>>,

            /// Leave out files larger than this many bytes. Default: 20 MiB.
            #[serde(default)]
            pub max_file_size: Option<u64>,

            /// The layout of the document: `plain` (the default: each file under a
            /// line with its path), `markdown` (a heading and a fenced code block
            /// per file) or `xml` (a `<file path="...">` element per file).
            #[serde(default)]
            pub format: FormatParam,

            /// Whether the document begins with the directory tree of the project
            /// (of all of it, not only of the selected files).
            #[serde(default = "on")]
            pub tree: bool,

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

            $($(#[$own_meta])* pub $own: $own_type,)*
        }

        impl $name {
            /// The run these arguments describe, with the paths among them resolved
            /// and checked against the directories the server serves (`roots`). A
            /// run of this server keeps to its project: it reads no link that leads
            /// out of it.
            pub fn run_options(&self, roots: &AllowedRoots) -> Result<RunOptions, Failure> {
                let root = roots.project(self.root.as_deref())?;
                let files = match &self.files {
                    Some(files) => Some(roots.files(&root, files)?),
                    None => None,
                };
                Ok(RunOptions {
                    format: self.format.0,
                    ignore: self.ignore.clone(),
                    ignore_files: self.use_ignore_files,
                    links_out_of_project: false,
                    include: self.include.clone(),
                    files,
                    extensions: self.extensions.clone(),
                    name_contains: self.name_contains.clone(),
                    content_contains: self.content_contains.clone(),
                    case_sensitive: self.case_sensitive,
                    max_file_size: self.max_file_size,
                    binary_markers: self.binary_markers,
                    tree: self.tree,
                    tree_ignore: self.tree_ignore.clone(),
                    prune_empty_dirs: self.prune_empty_dirs,
                    relative_paths: !self.absolute_paths,
                    header: match self.header {
                        true => Header::Now,
                        false => Header::None,
                    },
                    max_output: None,
                    ..RunOptions::new(root)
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

    /// The schema names every argument, with what it is for, and says that there
    /// are no others.
    #[test]
    fn the_schema_of_the_arguments_is_that_of_an_object_without_other_fields() {
        let concat = schema::<ConcatParams>();
        assert_eq!(concat["type"], "object");
        assert_eq!(concat["additionalProperties"], false);
        let properties = concat["properties"].as_object().unwrap();
        assert_eq!(properties.len(), 19);
        for (name, property) in properties {
            let description = property["description"].as_str().unwrap_or_default();
            assert!(!description.is_empty(), "{name} is described");
            // In one line, as an argument of one type that has a default or none.
            assert!(!description.contains('\n'), "{name}: {description:?}");
            assert!(property["type"].is_string(), "{name}: {property}");
            assert_ne!(property.get("default"), Some(&Value::Null), "{name}");
        }
        assert_eq!(properties["root"]["type"], "string");
        assert_eq!(properties["files"]["type"], "array");
        assert_eq!(properties["max_output_bytes"]["type"], "integer");
        assert_eq!(properties["include"]["default"], json!([]));
        assert_eq!(properties["tree"]["default"], true);
        assert_eq!(properties["use_ignore_files"]["default"], true);
        assert_eq!(
            properties["format"]["enum"],
            json!(["plain", "markdown", "xml"])
        );
        assert!(concat.get("required").is_none(), "{concat:?}");

        let plan = schema::<PlanParams>();
        assert_eq!(plan["properties"].as_object().unwrap().len(), 17);
        let count = schema::<CountTokensParams>();
        assert_eq!(count["required"], json!(["text"]));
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
            "max_file_size": null,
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

    #[test]
    fn a_schema_is_said_the_plain_way() {
        let mut property = object(json!({
            "type": ["string", "null"],
            "default": null,
            "description": "Wrapped in\nits source.\n\nA second\n  paragraph.",
        }));
        plain(&mut property);
        assert_eq!(
            Value::Object(property),
            json!({
                "type": "string",
                "description": "Wrapped in its source.\n\nA second paragraph.",
            })
        );
        // What is plain already stays as it is.
        let mut property = object(json!({"type": "boolean", "default": false}));
        plain(&mut property);
        assert_eq!(
            Value::Object(property),
            json!({"type": "boolean", "default": false})
        );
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
    /// of the facade, apart from what a server does differently: no header, and no
    /// link out of the project.
    #[test]
    fn a_call_without_arguments_is_a_run_with_the_defaults() {
        let (_dir, base, roots) = served();
        let plan: PlanParams = from_value(json!({})).unwrap();
        let expected = RunOptions {
            links_out_of_project: false,
            header: Header::None,
            ..RunOptions::new(base.join("allowed"))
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
            "max_file_size": 1024,
            "format": "xml",
            "tree": false,
            "tree_ignore": ["docs/"],
            "prune_empty_dirs": true,
            "binary_markers": true,
            "absolute_paths": true,
            "header": true,
        });
        let expected = RunOptions {
            format: Format::Xml,
            ignore: vec!["*.log".to_string()],
            ignore_files: false,
            links_out_of_project: false,
            include: vec!["src/".to_string()],
            files: Some(vec![PathBuf::from("src/main.rs")]),
            extensions: vec!["rs".to_string()],
            name_contains: Some("main".to_string()),
            content_contains: Some("fn".to_string()),
            case_sensitive: true,
            max_file_size: Some(1024),
            binary_markers: true,
            tree: false,
            tree_ignore: vec!["docs/".to_string()],
            prune_empty_dirs: true,
            relative_paths: false,
            header: Header::Now,
            max_output: None,
            ..RunOptions::new(base.join("allowed/project"))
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
