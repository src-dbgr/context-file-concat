//! The schemas a client lists with the tools: of their arguments and of their
//! results.
//!
//! Both are derived from the types the arguments are read into and the results are
//! written from, so they cannot say anything else than the server does. What is
//! derived is then said the way a client, and the model behind it, read it best. A
//! model reads the list of the tools in every session, so nothing is in it that
//! does not tell it something.

use rmcp::handler::server::common::{schema_for_input, schema_for_output};
use rmcp::model::JsonObject;
use rmcp::schemars::JsonSchema;
use serde_json::Value;
use std::sync::Arc;

/// The schema of the arguments `T`: the one their types and their descriptions
/// give, a model's only description of what to pass.
///
/// - An argument that may be left out is one of its type, not "of its type or
///   null": the plain form is what every client passes on to its model as it is. (A
///   call that says `null` for such an argument is read all the same.)
/// - A description is one line per paragraph, however its source is wrapped.
pub fn arguments<T: JsonSchema + 'static>() -> Arc<JsonObject> {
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

/// The schema of the result `T`, an object of the JSON: its shape, and nothing
/// else. What a field means is said where a model learns what a tool is for (the
/// description of the tool) and where a person looks it up (docs/cli.md); said
/// again for every field of every tool, it would double the list of the tools.
pub fn result<T: JsonSchema + 'static>() -> Arc<JsonObject> {
    let mut schema = Value::Object(JsonObject::clone(&schema_for_output::<T>()));
    shape_only(&mut schema);
    match schema {
        Value::Object(schema) => Arc::new(schema),
        _ => unreachable!("an object stays one"),
    }
}

/// Says the schema of one argument the plain way, see [`arguments`].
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
    // (How wide a number is in memory is nothing a caller has to know.)
    property.remove("format");
    if let Some(Value::String(description)) = property.get_mut("description") {
        let paragraphs: Vec<String> = description
            .split("\n\n")
            .map(|paragraph| paragraph.split_whitespace().collect::<Vec<_>>().join(" "))
            .collect();
        *description = paragraphs.join("\n\n");
    }
}

/// Leaves of `schema` what says how a value is shaped: no description (written for
/// the documentation of the types, with its links and its line breaks), and none
/// of the numbers' widths and lower bounds.
fn shape_only(schema: &mut Value) {
    match schema {
        Value::Object(object) => {
            // The names of the fields of an object are under `properties`: a field
            // that is called `description` is a field, not a description.
            for (name, value) in object.iter_mut() {
                match (name.as_str(), value) {
                    ("properties" | "$defs", Value::Object(named)) => {
                        named.values_mut().for_each(shape_only);
                    }
                    (_, value) => shape_only(value),
                }
            }
            for word in ["description", "format", "minimum", "$schema"] {
                object.remove(word);
            }
        }
        Value::Array(values) => values.iter_mut().for_each(shape_only),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::params::{ConcatParams, CountTokensParams, PlanParams};
    use cfc_interface::json::{ConcatOutput, PlanOutput, TokensOutput};
    use serde_json::json;

    fn object(value: Value) -> JsonObject {
        match value {
            Value::Object(object) => object,
            other => panic!("{other} is no object"),
        }
    }

    /// The schema names every argument, with what it is for, and says that there
    /// are no others.
    #[test]
    fn the_schema_of_the_arguments_is_that_of_an_object_without_other_fields() {
        let concat = arguments::<ConcatParams>();
        assert_eq!(concat["type"], "object");
        assert_eq!(concat["additionalProperties"], false);
        let properties = concat["properties"].as_object().unwrap();
        assert_eq!(properties.len(), 24);
        for (name, property) in properties {
            let description = property["description"].as_str().unwrap_or_default();
            assert!(!description.is_empty(), "{name} is described");
            // In one line, as an argument of one type that has a default or none.
            assert!(!description.contains('\n'), "{name}: {description:?}");
            assert!(property["type"].is_string(), "{name}: {property}");
            assert_ne!(property.get("default"), Some(&Value::Null), "{name}");
            assert!(property.get("format").is_none(), "{name}");
        }
        assert_eq!(properties["root"]["type"], "string");
        assert_eq!(properties["files"]["type"], "array");
        assert_eq!(properties["max_output_bytes"]["type"], "integer");
        assert_eq!(properties["max_output_bytes"]["minimum"], 0);
        assert_eq!(properties["token_budget"]["type"], "integer");
        assert_eq!(properties["token_budget"]["minimum"], 0);
        assert_eq!(properties["include"]["default"], json!([]));
        assert_eq!(properties["tree"]["default"], true);
        assert_eq!(properties["use_ignore_files"]["default"], true);
        assert_eq!(
            properties["format"]["enum"],
            json!(["plain", "markdown", "xml"])
        );
        assert_eq!(
            properties["tree_scope"]["enum"],
            json!(["project", "selection"])
        );
        // What the tree shows by default depends on the call: the description says.
        assert!(properties["tree_scope"].get("default").is_none());
        assert!(concat.get("required").is_none(), "{concat:?}");

        let plan = arguments::<PlanParams>();
        assert_eq!(plan["properties"].as_object().unwrap().len(), 22);
        let count = arguments::<CountTokensParams>();
        assert_eq!(count["required"], json!(["text"]));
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
        // What is plain already stays as it is; the width of a number goes.
        let mut property = object(json!({"type": "boolean", "default": false}));
        plain(&mut property);
        assert_eq!(
            Value::Object(property),
            json!({"type": "boolean", "default": false})
        );
        let mut property = object(json!({"type": "integer", "format": "uint64", "minimum": 0}));
        plain(&mut property);
        assert_eq!(
            Value::Object(property),
            json!({"type": "integer", "minimum": 0})
        );
    }

    /// The schema of a result says how the object is shaped, in full, and not a
    /// word beside that.
    #[test]
    fn the_schema_of_a_result_is_its_shape() {
        fn words(value: &Value, found: &mut Vec<String>) {
            match value {
                Value::Object(object) => {
                    for (name, value) in object {
                        match (name.as_str(), value) {
                            ("properties" | "$defs", Value::Object(named)) => {
                                named.values().for_each(|value| words(value, found));
                            }
                            (word, value) => {
                                found.push(word.to_string());
                                words(value, found);
                            }
                        }
                    }
                }
                Value::Array(values) => values.iter().for_each(|value| words(value, found)),
                _ => {}
            }
        }
        let schemas = [
            result::<ConcatOutput<'static>>(),
            result::<PlanOutput>(),
            result::<TokensOutput>(),
        ];
        for schema in &schemas {
            assert_eq!(schema["type"], "object");
            assert!(schema["properties"]["schema_version"].is_object());
            let mut found = Vec::new();
            words(&Value::Object(JsonObject::clone(schema)), &mut found);
            found.sort();
            found.dedup();
            for word in &found {
                let says_the_shape = ["$ref", "anyOf", "items", "required", "type"];
                assert!(says_the_shape.contains(&word.as_str()), "{word}");
            }
            let text = Value::Object(JsonObject::clone(schema)).to_string();
            assert!(!text.contains("[`") && !text.contains("\\n"), "{text}");
        }
        // The fields of a file are all there, among them the ones that may be null.
        let file = &schemas[0]["$defs"]["FileEntry"];
        assert_eq!(
            file["required"],
            json!([
                "path",
                "relative_path",
                "display_path",
                "size",
                "in_document",
                "skipped"
            ])
        );
        assert_eq!(
            file["properties"]["size"],
            json!({"type": ["integer", "null"]})
        );
        // A field may be called what a word of a schema is called.
        let mut schema = json!({
            "type": "object",
            "description": "goes",
            "properties": {"description": {"type": "string", "description": "goes too"}},
        });
        shape_only(&mut schema);
        assert_eq!(
            schema,
            json!({"type": "object", "properties": {"description": {"type": "string"}}})
        );
    }
}
