//! The input schema a tool advertises by default (#1682).
//!
//! Code-mode MCP clients render each `inputSchema` into a signature the model reads, and
//! string patterns and length and range bounds are most of that text. By default `tools/list`
//! advertises each input schema without them. The envelope keeps the property names, types,
//! `const`s, enums, `required`, `additionalProperties:false`, the selector alternatives (as
//! `anyOf`, below), `if`/`then`, defaults and descriptions. Bounds the model routinely needs, such as
//! `limit`'s, are stated in the descriptions.
//!
//! Dropping an assertion widens what a schema accepts, with three exceptions, each handled:
//! - under `not` it narrows, so `not` subschemas are kept as written;
//! - under `if` it changes which branch applies, so `if` subschemas are kept as written;
//! - under `oneOf` it can make a second alternative match an instance only one matched, which
//!   `oneOf` then refuses, so every `oneOf` becomes `anyOf`. An instance that matches exactly
//!   one alternative matches at least one. Code-mode renderers draw `anyOf` and `oneOf` alike.
//!
//! The envelope therefore accepts every instance the full schema accepts. The server still
//! validates every call against the full schema (`tools::check`), so it rejects exactly what it
//! rejected before. The full schemas stay in `catalog::entries()` (`trellis mcp
//! --full-output-schemas`).
use serde_json::{Map, Value};

/// The bound keywords the envelope drops.
pub const BOUNDS: [&str; 11] = [
    "pattern",
    "minLength",
    "maxLength",
    "minimum",
    "maximum",
    "exclusiveMinimum",
    "exclusiveMaximum",
    "multipleOf",
    "minItems",
    "maxItems",
    "uniqueItems",
];

/// Keywords whose value is a map from names to subschemas.
const SCHEMA_MAPS: [&str; 3] = ["properties", "$defs", "patternProperties"];
/// Keywords whose value is a subschema or an array of them.
const SUBSCHEMAS: [&str; 8] = [
    "items",
    "prefixItems",
    "additionalProperties",
    "allOf",
    "anyOf",
    "then",
    "else",
    "contains",
];

/// The advertised envelope of a full, self-contained tool input schema.
pub fn envelope(full: &Value) -> Value {
    let mut schema = full.clone();
    strip(&mut schema);
    schema
}

fn strip(schema: &mut Value) {
    let Value::Object(object) = schema else {
        return;
    };
    object.retain(|keyword, _| !BOUNDS.contains(&keyword.as_str()));
    if let Some(one_of) = object.remove("oneOf") {
        if object.contains_key("anyOf") {
            let all_of = object
                .entry("allOf")
                .or_insert_with(|| Value::Array(Vec::new()));
            all_of
                .as_array_mut()
                .expect("allOf is an array")
                .push(serde_json::json!({"anyOf": one_of}));
        } else {
            object.insert("anyOf".to_owned(), one_of);
        }
    }
    for (keyword, value) in object.iter_mut() {
        if SCHEMA_MAPS.contains(&keyword.as_str()) {
            value
                .as_object_mut()
                .map(Map::values_mut)
                .into_iter()
                .flatten()
                .for_each(strip);
        } else if SUBSCHEMAS.contains(&keyword.as_str()) {
            match value {
                Value::Array(items) => items.iter_mut().for_each(strip),
                other => strip(other),
            }
        }
        // `not` and `if` stay as written; `const`, `enum`, `default` and the rest are values.
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use serde_json::json;

    /// A schema with every kind of bound, including bounds that alone tell its two `oneOf`
    /// alternatives apart: `{"a":"x","n":4,"e":"p"}` matches only the first in full, and both
    /// once the bounds go, so a `oneOf` kept as written would refuse it.
    pub(crate) fn overlapping() -> Value {
        json!({
            "type":"object","additionalProperties":false,"required":["a"],
            "$defs":{"Id":{"type":"string","pattern":"^x$","maxLength":9}},
            "properties":{
                "a":{"$ref":"#/$defs/Id"},
                "n":{"type":"integer","minimum":1,"maximum":50,"default":10,
                    "description":"At most 50."},
                "e":{"enum":["p","q"]},
                "l":{"type":"array","items":{"type":"string","minLength":1},
                    "minItems":1,"maxItems":3,"uniqueItems":true}
            },
            "allOf":[{"oneOf":[{"required":["a"],"not":{"properties":{"n":{"maximum":3}}}},
                {"if":{"properties":{"e":{"const":"p"},"n":{"minimum":2}}},
                 "then":{"properties":{"a":{"pattern":"^y$"}}}}]}]
        })
    }

    #[test]
    fn bounds_go_and_everything_else_stays() {
        assert_eq!(
            envelope(&overlapping()),
            json!({
                "type":"object","additionalProperties":false,"required":["a"],
                "$defs":{"Id":{"type":"string"}},
                "properties":{
                    "a":{"$ref":"#/$defs/Id"},
                    "n":{"type":"integer","default":10,"description":"At most 50."},
                    "e":{"enum":["p","q"]},
                    "l":{"type":"array","items":{"type":"string"}}
                },
                "allOf":[{"anyOf":[{"required":["a"],"not":{"properties":{"n":{"maximum":3}}}},
                    {"if":{"properties":{"e":{"const":"p"},"n":{"minimum":2}}},
                     "then":{"properties":{"a":{}}}}]}]
            })
        );
    }

    /// A `oneOf` beside an `anyOf` joins `allOf` as an `anyOf` of its own.
    #[test]
    fn a_one_of_beside_an_any_of_joins_all_of() {
        let full = json!({"anyOf":[{"required":["a"]},{"required":["b"]}],
            "oneOf":[{"required":["c"]},{"required":["d"]}],"allOf":[{"required":["e"]}]});
        assert_eq!(
            envelope(&full),
            json!({"anyOf":[{"required":["a"]},{"required":["b"]}],
                "allOf":[{"required":["e"]},{"anyOf":[{"required":["c"]},{"required":["d"]}]}]})
        );
        let alone = json!({"oneOf":[{"required":["c"]},{"required":["d"]}]});
        assert_eq!(
            envelope(&alone),
            json!({"anyOf":[{"required":["c"]},{"required":["d"]}]})
        );
    }

    /// `not` and `if` keep their bounds, so a `$ref` from them to a definition the envelope
    /// stripped would change what they test. No catalog input schema has one.
    #[test]
    fn no_kept_subschema_reads_a_stripped_definition() {
        fn refs_under_kept(schema: &Value, kept: bool, found: &mut Vec<String>) {
            match schema {
                Value::Object(object) => {
                    for (keyword, value) in object {
                        if kept && keyword == "$ref" {
                            found.push(value.to_string());
                        }
                        refs_under_kept(value, kept || keyword == "not" || keyword == "if", found);
                    }
                }
                Value::Array(items) => items.iter().for_each(|v| refs_under_kept(v, kept, found)),
                _ => {}
            }
        }
        for entry in crate::mcp::catalog::advertised(
            crate::mcp::catalog::OutputSchemas::Full,
            crate::mcp::catalog::ToolSet::All,
        )
        .into_iter()
        .chain([crate::mcp::explore::entry()])
        {
            let mut found = Vec::new();
            refs_under_kept(&entry["inputSchema"], false, &mut found);
            assert!(found.is_empty(), "{}: {found:?}", entry["name"]);
        }
    }
}
