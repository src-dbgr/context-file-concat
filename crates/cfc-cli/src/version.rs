//! What `cfc version --json` writes: an object of the JSON that only the command
//! line tool has, because it describes the command line tool.

use cfc_core::Format;
use cfc_interface::json::{SCHEMA_VERSION, TOKEN_ENCODING};
use serde::Serialize;

/// What `cfc version --json` writes: what this `cfc` is and can do, for a tool to
/// ask before it relies on it.
#[derive(Debug, Serialize)]
pub struct VersionOutput {
    /// [`SCHEMA_VERSION`]: the schema this `cfc` writes.
    pub schema_version: u32,
    /// `version`.
    pub command: &'static str,
    /// The version of the tool.
    pub version: &'static str,
    /// The commands it has.
    pub commands: Vec<String>,
    /// The formats of `--format`.
    pub formats: Vec<&'static str>,
    /// The encodings tokens are counted in.
    pub token_encodings: Vec<&'static str>,
    /// What it can do beyond the first version of the interface, by name
    /// ([`FEATURES`]). A name is added with the ability and never taken away
    /// within a schema version.
    pub features: Vec<&'static str>,
}

/// The abilities [`VersionOutput::features`] names: `--files-from`, `--progress`,
/// `--include-document`, directories where files are named (`--file`,
/// `--files-from`), a tree of the selection (`--tree selection`), and a scan that
/// applies the ignore files above the root up to the root of its repository and
/// never lists the metadata of a version control system, a run over the
/// changed files (`--changed`, `--since`, `--diff`), a document of the files
/// that fit a budget of tokens (`--token-budget`), and a run that keeps to its
/// project (`--keep-to-project`).
pub const FEATURES: [&str; 9] = [
    "files_from",
    "progress",
    "include_document",
    "directories_in_files",
    "tree_selection",
    "ignore_files_above",
    "changed",
    "token_budget",
    "keep_to_project",
];

impl VersionOutput {
    /// The description of this build, with the commands it is told.
    pub fn new(version: &'static str, commands: Vec<String>) -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            command: "version",
            version,
            commands,
            formats: Format::ALL.iter().map(|format| format.name()).collect(),
            token_encodings: vec![TOKEN_ENCODING],
            features: FEATURES.to_vec(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, to_value};

    #[test]
    fn the_version_names_what_the_tool_can_do() {
        let version = VersionOutput::new("1.2.3", vec!["concat".to_string()]);
        assert_eq!(
            to_value(version).unwrap(),
            json!({
                "schema_version": 1,
                "command": "version",
                "version": "1.2.3",
                "commands": ["concat"],
                "formats": ["plain", "markdown", "xml"],
                "token_encodings": ["cl100k_base"],
                "features": [
                    "files_from",
                    "progress",
                    "include_document",
                    "directories_in_files",
                    "tree_selection",
                    "ignore_files_above",
                    "changed",
                    "token_budget",
                    "keep_to_project"
                ],
            })
        );
    }
}
