//! What a tool answers with: the results and the failures of `cfc`, as results of
//! a tool call.
//!
//! A result is text for the model, followed by the JSON of the machine interface of
//! `cfc` (`cfc_interface::json`, described in docs/cli.md), which is the structured
//! content of the result as well. A failure is the JSON of an error with `isError`
//! set, followed by a hint where there is something the caller can do about it.
//! Nothing is worded or shaped here that `cfc` words or shapes.

use cfc_interface::error::{ErrorKind, Failure};
use cfc_interface::json::ErrorOutput;
use rmcp::model::{CallToolResult, ContentBlock};
use rmcp::ErrorData;
use serde::Serialize;
use serde_json::Value;

/// An object of the machine interface as the line of JSON `cfc` would write for it.
pub struct Structured<'a, T> {
    output: &'a T,
    text: String,
}

/// What the interface writes can be written; if it ever cannot, that is a failure
/// of the server, not of the call.
fn unwritable(error: serde_json::Error) -> ErrorData {
    ErrorData::internal_error(format!("the result could not be written: {error}"), None)
}

impl<'a, T: Serialize> Structured<'a, T> {
    /// `output` as JSON.
    pub fn of(output: &'a T) -> Result<Self, ErrorData> {
        let text = serde_json::to_string(output).map_err(unwritable)?;
        Ok(Self { output, text })
    }

    /// The size of the JSON as text, in bytes.
    pub fn len(&self) -> u64 {
        self.text.len() as u64
    }

    /// The content of a result that ends with this object, and the object as the
    /// structured content of the result.
    fn into_result(
        self,
        before: Option<String>,
        after: Option<String>,
    ) -> Result<(Vec<ContentBlock>, Value), ErrorData> {
        let value = serde_json::to_value(self.output).map_err(unwritable)?;
        let content = before
            .into_iter()
            .chain([self.text])
            .chain(after)
            .map(ContentBlock::text)
            .collect();
        Ok((content, value))
    }
}

/// The result of a tool that succeeded: `text` for the model (a summary, or the
/// document), then the JSON.
pub fn success<T: Serialize>(
    text: String,
    structured: Structured<'_, T>,
) -> Result<CallToolResult, ErrorData> {
    let (content, value) = structured.into_result(Some(text), None)?;
    let mut result = CallToolResult::success(content);
    result.structured_content = Some(value);
    Ok(result)
}

/// The result of a tool that failed with `error`: the JSON `cfc --json` writes for
/// it, and what the caller can do about it, if anything.
pub fn failure(error: &Failure, hint: Option<String>) -> Result<CallToolResult, ErrorData> {
    let output = ErrorOutput::from(error);
    let (content, value) = Structured::of(&output)?.into_result(None, hint)?;
    let mut result = CallToolResult::error(content);
    result.structured_content = Some(value);
    Ok(result)
}

/// What a caller can do about a failure of `kind`. `roots` are the directories the
/// server serves, as a sentence names them.
pub fn hint(kind: ErrorKind, roots: &str) -> Option<String> {
    match kind {
        ErrorKind::OutputTooLarge => Some(
            "Narrow the selection (include, extensions, files, ignore, content_contains) and \
             ask the tool `plan` for the size first: its `estimated_bytes` has to stay below \
             the limit."
                .to_string(),
        ),
        ErrorKind::OutsideProject => Some(format!(
            "This server reads only what lies inside {roots}, and follows no link that leads \
             out of a project."
        )),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cfc_core::CoreError;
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
    fn a_result_is_text_followed_by_the_json_of_cfc() {
        let output = TokensOutput::new(None, 11, 2);
        let structured = Structured::of(&output).unwrap();
        assert_eq!(structured.len(), structured.text.len() as u64);
        let result = success("2 tokens".to_string(), structured).unwrap();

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
        assert_eq!(texts[0], "2 tokens");
        assert_eq!(serde_json::from_str::<Value>(&texts[1]).unwrap(), expected);
        assert_eq!(texts[1], serde_json::to_string(&output).unwrap());
    }

    #[test]
    fn a_failure_is_the_error_of_cfc_and_what_to_do_about_it() {
        let error: Failure = CoreError::OutputTooLarge { limit: 2048 }.into();
        let result = failure(&error, hint(error.kind, "/work")).unwrap();
        assert_eq!(result.is_error, Some(true));
        let expected = json!({
            "schema_version": 1,
            "error": {
                "kind": "output_too_large",
                "message": "The output would be larger than the limit of 2 KiB",
                "path": null,
                "limit": 2048,
            },
        });
        assert_eq!(result.structured_content, Some(expected.clone()));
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
        let result = failure(&cancelled, hint(cancelled.kind, "/work")).unwrap();
        assert_eq!(texts(&result).len(), 1);
        assert_eq!(
            result.structured_content.unwrap()["error"]["kind"],
            "cancelled"
        );
    }
}
