//! What a tool answers with: the results and the failures of the front ends, as
//! results of a tool call.
//!
//! A result is text for the model, followed by an object of the JSON
//! (`cfc_interface::json`, described in docs/cli.md) as a second text, and the same
//! object as the structured content of the result. A failure is the object of a
//! failure as text, with `isError` set, followed by a hint where there is something
//! the caller can do about it. Nothing is worded or shaped here that the interface
//! words or shapes.
//!
//! **The limit.** A server is told the most it may answer with (`--max-output`),
//! and that is the most of *everything* a result of `plan` or `concat` holds: the
//! text, the object as text, and the object as structured content. An answer
//! beyond it is no answer ([`Answer::within`]): a model has no use for a part of
//! it, and no room for all of it.

use cfc_core::CoreError;
use cfc_interface::error::{ErrorKind, Failure};
use cfc_interface::json::ErrorOutput;
use rmcp::model::{CallToolResult, ContentBlock};
use serde::Serialize;
use serde_json::Value;

/// What a tool that succeeded answers with. Making it is work (an object of many
/// files is written out): it is made off the runtime ([`crate::run::blocking`]).
#[derive(Debug)]
pub struct Answer {
    /// For the model: a summary, or the document.
    text: String,
    /// The object, as it is sent as structured content ...
    object: Value,
    /// ... and as one line of text.
    line: String,
}

impl Answer {
    /// `text`, followed by `output`, an object of the JSON.
    pub fn new(text: String, output: &impl Serialize) -> Result<Self, Failure> {
        Self::describing(output, |_| text)
    }

    /// `output`, an object of the JSON, after the text `text` makes for it. `text`
    /// is told how many bytes the object is as a line, for a text that says
    /// something about sizes.
    ///
    /// The line is the one every front end writes for the object, its fields in
    /// the order the interface declares them. The structured content is the same
    /// object as a value, which knows no order (a client receives its fields
    /// sorted by name), so the object is written out twice: once as the line, once
    /// as the value. Both are one pass over the object.
    pub fn describing<T: Serialize>(
        output: &T,
        text: impl FnOnce(u64) -> String,
    ) -> Result<Self, Failure> {
        // What the interface writes can be written; if it ever cannot, that is a
        // failure of the server, not of the call.
        let unwritable = |error: serde_json::Error| {
            Failure::new(
                ErrorKind::Internal,
                format!("The result could not be written: {error}"),
            )
        };
        let line = serde_json::to_string(output).map_err(unwritable)?;
        let object = serde_json::to_value(output).map_err(unwritable)?;
        let text = text(line.len() as u64);
        Ok(Self { text, object, line })
    }

    /// How much a client is sent of this answer, in bytes ([`size_of`]).
    pub fn size(&self) -> u64 {
        size_of(self.text.len() as u64, self.line.len() as u64)
    }

    /// This answer if it is no larger than `limit` bytes; the failure of an output
    /// that is too large otherwise, in the words of the core.
    pub fn within(self, limit: u64) -> Result<Self, Failure> {
        match self.size() <= limit {
            true => Ok(self),
            false => Err(CoreError::OutputTooLarge { limit }.into()),
        }
    }

    /// The result of the tool call.
    pub fn into_result(self) -> CallToolResult {
        let mut result = CallToolResult::success(vec![
            ContentBlock::text(self.text),
            ContentBlock::text(self.line),
        ]);
        result.structured_content = Some(self.object);
        result
    }
}

/// How much a client is sent of an answer whose text is `text` bytes and whose
/// object is `line` bytes as a line: the text, and the object twice, as text and as
/// structured content. (What the protocol puts around them is not counted.)
pub fn size_of(text: u64, line: u64) -> u64 {
    text + 2 * line
}

/// The result of a tool that failed with `error`: the object of a failure as text,
/// and what the caller can do about it, if anything.
///
/// It has no structured content: the tools say what the structured content of
/// their results looks like (their output schemas), and that is the object of a
/// success. A client that checks would refuse a failure for not being one.
pub fn failure(error: &Failure, hint: Option<String>) -> CallToolResult {
    let line = serde_json::to_string(&ErrorOutput::from(error))
        // (An object of strings and numbers: it can be written.)
        .unwrap_or_else(|_| error.message.clone());
    let content = [Some(line), hint].into_iter().flatten();
    CallToolResult::error(content.map(ContentBlock::text).collect())
}

/// What a caller can do about a failure of `kind`. `roots` are the directories the
/// server serves, as a sentence names them.
pub fn hint(kind: ErrorKind, roots: &str) -> Option<String> {
    match kind {
        ErrorKind::OutputTooLarge => Some(
            "Narrow the selection (include, extensions, files, ignore, content_contains) and \
             ask the tool `plan` for the size first: its `estimated_bytes` has to stay well \
             below the limit. The limit covers everything a tool returns: the document, and \
             the list of its files, which is sent as text and as structured content."
                .to_string(),
        ),
        ErrorKind::TokenBudgetTooSmall => Some(
            "The document takes `tokens_needed` tokens before its first file: for its \
             directory tree, the list of the changes and their diff. Pass a `token_budget` \
             above that, or make that part smaller: `tree_scope`: `selection` (the default \
             with a budget) or `tree`: false instead of a tree of the project, `diff`: false, \
             a narrower selection of changed files."
                .to_string(),
        ),
        ErrorKind::OutsideProject => Some(format!(
            "This server reads only what lies inside {roots}, and follows no link that leads \
             out of a project. A path that leaves these directories is refused even if it \
             would lead back into them."
        )),
        ErrorKind::VcsMetadata => Some(
            "This server does not read what a version control system keeps for itself \
             (.git, .hg, .svn, .jj): not as the files of a call, and not as its root. Name \
             the directory of the project."
                .to_string(),
        ),
        ErrorKind::InvalidRevision => Some(
            "`since` takes what git reads as one commit of the repository of the project: a \
             tag, a branch or a commit (`v1.2.0`, `main`, `HEAD~3`). Leave it out to get the \
             changes since the last commit."
                .to_string(),
        ),
        ErrorKind::Git => Some(format!(
            "`changed` asks git (2.32 or newer), which has to be installed where the server runs, about the \
             repository the project lies in. The repository has to begin inside {roots} (the \
             project, or a directory above it that the server serves) and to be kept there: \
             the server follows no worktree or submodule to a repository elsewhere. Without \
             `changed` the call needs no repository."
        )),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cfc_interface::json::TokensOutput;
    use serde_json::json;

    fn texts(result: &CallToolResult) -> Vec<String> {
        let value = serde_json::to_value(result).unwrap();
        value["content"]
            .as_array()
            .unwrap()
            .iter()
            .map(|block| {
                assert_eq!(block["type"], "text");
                block["text"].as_str().unwrap().to_string()
            })
            .collect()
    }

    #[test]
    fn a_result_is_text_followed_by_the_object_of_the_json() {
        let output = TokensOutput::new(None, 11, 2);
        let result = Answer::new("2 tokens".to_string(), &output)
            .unwrap()
            .into_result();

        let expected = json!({
            "schema_version": 1,
            "command": "tokens",
            "input": null,
            "bytes": 11,
            "tokens": {"encoding": "cl100k_base", "count": 2},
        });
        assert_eq!(result.is_error, Some(false));
        assert_eq!(result.structured_content, Some(expected.clone()));
        let texts = texts(&result);
        assert_eq!(texts.len(), 2);
        assert_eq!(texts[0], "2 tokens");
        // The line is the one every front end writes: the fields in their order.
        assert_eq!(texts[1], serde_json::to_string(&output).unwrap());
        assert!(texts[1].starts_with(r#"{"schema_version":1,"command":"tokens","#));
        assert_eq!(serde_json::from_str::<Value>(&texts[1]).unwrap(), expected);
    }

    /// The limit is one of everything that is sent: the text, and the object twice.
    #[test]
    fn an_answer_beyond_the_limit_is_a_failure() {
        let output = TokensOutput::new(None, 11, 2);
        let answer = || Answer::new("2 tokens".to_string(), &output).unwrap();
        let line = serde_json::to_string(&output).unwrap();
        let size = ("2 tokens".len() + 2 * line.len()) as u64;
        assert_eq!(answer().size(), size);
        assert_eq!(size_of(8, line.len() as u64), size);
        // A text may be made for the object once its size is known.
        let described = Answer::describing(&output, |line| format!("{line} bytes")).unwrap();
        assert_eq!(described.text, format!("{} bytes", line.len()));

        assert!(answer().within(size).is_ok());
        assert!(answer().within(u64::MAX).is_ok());
        let too_large = answer().within(size - 1).unwrap_err();
        assert_eq!(too_large.kind, ErrorKind::OutputTooLarge);
        assert_eq!(too_large.limit(), Some(size - 1));
        // The text alone would have fitted, and so would the object.
        assert!(size - 1 > "2 tokens".len() as u64 + line.len() as u64);
        assert_eq!(
            answer().within(0).unwrap_err().kind,
            ErrorKind::OutputTooLarge
        );
    }

    #[test]
    fn a_failure_is_the_object_of_a_failure_and_what_to_do_about_it() {
        let error: Failure = CoreError::OutputTooLarge { limit: 2048 }.into();
        let result = failure(&error, hint(error.kind, "/work"));
        assert_eq!(result.is_error, Some(true));
        // No structured content: that is the object of a success, by its schema.
        assert_eq!(result.structured_content, None);
        let expected = json!({
            "schema_version": 1,
            "error": {
                "kind": "output_too_large",
                "message": "The output would be larger than the limit of 2 KiB",
                "path": null,
                "limit": 2048,
            },
        });
        let blocks = texts(&result);
        assert_eq!(blocks.len(), 2);
        assert_eq!(serde_json::from_str::<Value>(&blocks[0]).unwrap(), expected);
        assert!(blocks[1].contains("`plan`"), "{}", blocks[1]);

        let outside = hint(ErrorKind::OutsideProject, "/work or /home/me/src").unwrap();
        assert!(
            outside.contains("inside /work or /home/me/src"),
            "{outside}"
        );

        // Nothing to add to a failure that says it all.
        let cancelled = Failure::cancelled();
        let result = failure(&cancelled, hint(cancelled.kind, "/work"));
        let blocks = texts(&result);
        assert_eq!(blocks.len(), 1);
        let object: Value = serde_json::from_str(&blocks[0]).unwrap();
        assert_eq!(object["error"]["kind"], "cancelled");
    }
}
