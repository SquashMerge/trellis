//! The input schema a tool advertises by default (#1682).
//!
//! Code-mode MCP clients render each `inputSchema` into a signature the model reads, and
//! string patterns and length and range bounds are most of that text. By default `tools/list`
//! advertises each input schema without them. The envelope keeps the property names, types,
//! `const`s, enums, `required`, `additionalProperties:false`, the selector `allOf`/`oneOf`
//! structure, `if`/`then`, defaults and descriptions. Bounds the model routinely needs, such as
//! `limit`'s, are stated in the descriptions.
//!
//! Dropping an assertion only widens what a schema accepts, except under `not` or `if`, where
//! it could narrow it, so those subschemas are kept as written. The envelope therefore accepts
//! every instance the full schema accepts. The server still validates every call against the
//! full schema (`tools::check`), so it rejects exactly what it rejected before. The full schemas
//! stay in `catalog::entries()` (`trellis mcp --full-output-schemas`).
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
const SUBSCHEMAS: [&str; 9] = [
    "items",
    "prefixItems",
    "additionalProperties",
    "allOf",
    "anyOf",
    "oneOf",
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
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn bounds_go_and_everything_else_stays() {
        let full = json!({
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
        });
        assert_eq!(
            envelope(&full),
            json!({
                "type":"object","additionalProperties":false,"required":["a"],
                "$defs":{"Id":{"type":"string"}},
                "properties":{
                    "a":{"$ref":"#/$defs/Id"},
                    "n":{"type":"integer","default":10,"description":"At most 50."},
                    "e":{"enum":["p","q"]},
                    "l":{"type":"array","items":{"type":"string"}}
                },
                "allOf":[{"oneOf":[{"required":["a"],"not":{"properties":{"n":{"maximum":3}}}},
                    {"if":{"properties":{"e":{"const":"p"},"n":{"minimum":2}}},
                     "then":{"properties":{"a":{}}}}]}]
            })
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
