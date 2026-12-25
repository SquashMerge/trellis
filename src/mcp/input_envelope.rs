//! The input schema a tool advertises by default (#1682).
//!
//! Code-mode MCP clients render each `inputSchema` into a signature the model reads, and
//! string patterns and length and range bounds are most of that text. By default `tools/list`
//! advertises each input schema without them. The envelope keeps the property names, types,
//! `const`s, enums, `required`, `additionalProperties:false`, the selector alternatives (as
//! `anyOf`, below), `if`/`then`, defaults and descriptions. Bounds the model routinely needs, such as
//! `limit`'s, are stated in the descriptions.
//!
//! The guarantee below holds for the fragment of JSON Schema the catalog's inputs use, which
//! [`supported`] checks, failing closed: a schema uses only the keywords the catalog's inputs
//! use ([`KEYWORDS`], with the bound keywords [`BOUNDS`]), every `$ref` names a root definition
//! (`#/$defs/<name>`), and none sits under `not` or `if`. Any other keyword in schema position,
//! such as `contains`, `dependencies` or one this code has never heard of, is refused. A full
//! input schema outside the fragment is refused when the envelope is built (a debug assertion,
//! and a test over every catalog input), not rewritten; a new keyword amends the rule first.
//!
//! Within that fragment, dropping an assertion widens what a schema accepts, with three
//! exceptions, each handled:
//! - under `not` it narrows, so `not` subschemas are kept as written;
//! - under `if` it changes which branch applies, so `if` subschemas are kept as written;
//! - under `oneOf` it can make a second alternative match an instance only one matched, which
//!   `oneOf` then refuses, so every `oneOf` becomes `anyOf`. An instance that matches exactly
//!   one alternative matches at least one. Code-mode renderers draw `anyOf` and `oneOf` alike.
//!
//! Renaming a `oneOf` breaks no reference, since every reference names a root definition. The
//! envelope therefore accepts every instance the full schema accepts. The server still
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

/// The keywords, besides [`BOUNDS`] and the annotations, a schema of the supported fragment may
/// use: those of the catalog's inputs. Anything else in schema position is refused.
pub const KEYWORDS: [&str; 15] = [
    // Subschemas.
    "properties",
    "$defs",
    "additionalProperties",
    "items",
    "allOf",
    "anyOf",
    "oneOf",
    "not",
    "if",
    "then",
    "else",
    // A reference to a root definition.
    "$ref",
    // Values, never read as schemas.
    "type",
    "required",
    "enum",
];
/// Value and annotation keywords whose contents are opaque.
const VALUES: [&str; 3] = ["const", "default", "description"];
/// Keywords whose value is a map from names to subschemas.
const SCHEMA_MAPS: [&str; 2] = ["properties", "$defs"];
/// Keywords whose value is a subschema or an array of them.
const SUBSCHEMAS: [&str; 6] = [
    "items",
    "additionalProperties",
    "allOf",
    "anyOf",
    "then",
    "else",
];

/// The advertised envelope of a full, self-contained tool input schema in the [`supported`]
/// fragment.
pub fn envelope(full: &Value) -> Value {
    if cfg!(debug_assertions)
        && let Err(reason) = supported(full)
    {
        panic!("input schema outside the envelope's fragment: {reason}");
    }
    let mut schema = full.clone();
    strip(&mut schema);
    schema
}

/// Whether a full input schema is in the fragment whose envelope only widens: see the module
/// documentation. The error says where it leaves it.
pub fn supported(full: &Value) -> Result<(), String> {
    check(full, full, "", false)
}

/// A definition name a reference can spell as written: JSON Pointer unescapes `~0` and `~1` and
/// URI fragments are percent-decoded before a `$ref` is resolved, so a name with `~`, `%` or `/`
/// could resolve somewhere other than the definition it spells (#1682 review).
fn plain(name: &str) -> bool {
    !name.is_empty() && !name.contains(['%', '~', '/'])
}

fn check(root: &Value, schema: &Value, at: &str, kept: bool) -> Result<(), String> {
    let object = match schema {
        Value::Bool(_) => return Ok(()),
        Value::Object(object) => object,
        _ => return Err(format!("{at} is not a schema")),
    };
    for (keyword, value) in object {
        let here = format!("{at}/{keyword}");
        let known = KEYWORDS.contains(&keyword.as_str())
            || BOUNDS.contains(&keyword.as_str())
            || VALUES.contains(&keyword.as_str());
        if !known {
            return Err(format!("{here} is not supported"));
        }
        match keyword.as_str() {
            "$ref" => {
                let name = value
                    .as_str()
                    .and_then(|reference| reference.strip_prefix("#/$defs/"))
                    .filter(|name| plain(name))
                    .ok_or_else(|| format!("{here} does not name a root definition"))?;
                if root["$defs"].get(name).is_none() {
                    return Err(format!("{here} names a missing definition"));
                }
                if kept {
                    return Err(format!("{here} is under `not` or `if`"));
                }
            }
            keyword if SCHEMA_MAPS.contains(&keyword) => {
                let map = value
                    .as_object()
                    .ok_or_else(|| format!("{here} is not a map"))?;
                for (name, inner) in map {
                    if keyword == "$defs" && !plain(name) {
                        return Err(format!("{here}/{name} is not a plain definition name"));
                    }
                    check(root, inner, &format!("{here}/{name}"), kept)?;
                }
            }
            "allOf" | "anyOf" | "oneOf" => {
                let items = value
                    .as_array()
                    .ok_or_else(|| format!("{here} is not an array"))?;
                for (index, inner) in items.iter().enumerate() {
                    check(root, inner, &format!("{here}/{index}"), kept)?;
                }
            }
            "additionalProperties" | "items" | "then" | "else" => check(root, value, &here, kept)?,
            "not" | "if" => check(root, value, &here, true)?,
            // `type`, `required`, `enum`, the bounds and the annotations hold values.
            _ => {}
        }
    }
    Ok(())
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

    /// Every catalog input is in the fragment whose envelope only widens.
    #[test]
    fn every_catalog_input_is_supported() {
        for entry in crate::mcp::catalog::advertised(
            crate::mcp::catalog::OutputSchemas::Full,
            crate::mcp::catalog::ToolSet::Classic,
        )
        .into_iter()
        .chain(crate::mcp::catalog::advertised(
            crate::mcp::catalog::OutputSchemas::Full,
            crate::mcp::catalog::ToolSet::Default,
        )) {
            assert_eq!(
                supported(&entry["inputSchema"]),
                Ok(()),
                "{}",
                entry["name"]
            );
        }
        assert_eq!(supported(&overlapping()), Ok(()));
        // A property may be named like an unsupported keyword.
        let named = json!({"properties":{"contains":{"type":"string","maxLength":3}}});
        assert_eq!(supported(&named), Ok(()));
    }

    /// Schemas whose envelope could refuse what they accept, or whose references the renaming
    /// could break, are refused (#1682 review).
    #[test]
    fn shapes_outside_the_fragment_are_refused() {
        let defs = json!({"D":{"type":"string","maxLength":3}});
        for (schema, reason) in [
            // `[1,2]` has one match in full; without `maximum` both match.
            (
                json!({"type":"array","contains":{"type":"integer","maximum":1},"maxContains":1}),
                "/contains is not supported",
            ),
            (
                json!({"type":"array","maxContains":1}),
                "/maxContains is not supported",
            ),
            // Ajv 2020 still applies the legacy `dependencies`: a hidden `not`, or a `$ref` to a
            // definition the envelope strips, would narrow it.
            (
                json!({"dependencies":{"n":{"not":{"properties":{"n":{"maximum":1}}}}}}),
                "/dependencies is not supported",
            ),
            (
                json!({"$defs":defs,"dependencies":{"n":{"$ref":"#/$defs/D"}}}),
                "/dependencies is not supported",
            ),
            (
                json!({"type":"string","x-unknown":{"not":{}}}),
                "/x-unknown is not supported",
            ),
            (
                json!({"type":"string","format":"uuid"}),
                "/format is not supported",
            ),
            (
                json!({"items":[{"type":"string"}]}),
                "/items is not a schema",
            ),
            // Percent-decoding and JSON Pointer unescaping would resolve these into `D/oneOf/0`
            // or elsewhere, not into a definition named as written.
            (
                json!({"$defs":{"D":{"oneOf":[{"type":"string"}]}},
                    "properties":{"p":{"$ref":"#/$defs/D%2FoneOf%2F0"}}}),
                "/properties/p/$ref does not name a root definition",
            ),
            (
                json!({"$defs":defs,"properties":{"p":{"$ref":"#/$defs/D~1maxLength"}}}),
                "/properties/p/$ref does not name a root definition",
            ),
            (
                json!({"$defs":defs,"properties":{"p":{"$ref":"#/$defs/D~0"}}}),
                "/properties/p/$ref does not name a root definition",
            ),
            (
                json!({"$defs":{"D%2FoneOf%2F0":{"type":"string"}}}),
                "/$defs/D%2FoneOf%2F0 is not a plain definition name",
            ),
            (
                json!({"properties":{"p":{"propertyNames":{"maxLength":2}}}}),
                "/properties/p/propertyNames is not supported",
            ),
            // The renamed `oneOf` would leave this pointing nowhere.
            (
                json!({"allOf":[{"oneOf":[{"type":"string"},{"type":"null"}]}],
                    "properties":{"p":{"$ref":"#/allOf/0/oneOf/0"}}}),
                "/properties/p/$ref does not name a root definition",
            ),
            (
                json!({"$defs":defs,"properties":{"p":{"$ref":"#/$defs/D/maxLength"}}}),
                "/properties/p/$ref does not name a root definition",
            ),
            (
                json!({"properties":{"p":{"$ref":"#/$defs/Missing"}}}),
                "/properties/p/$ref names a missing definition",
            ),
            (
                json!({"$defs":defs,"not":{"properties":{"p":{"$ref":"#/$defs/D"}}}}),
                "/not/properties/p/$ref is under `not` or `if`",
            ),
            (
                json!({"$defs":defs,"if":{"properties":{"p":{"$ref":"#/$defs/D"}}},"then":{}}),
                "/if/properties/p/$ref is under `not` or `if`",
            ),
        ] {
            assert_eq!(supported(&schema), Err(reason.to_owned()), "{schema}");
        }
    }

    #[test]
    #[cfg(debug_assertions)]
    #[should_panic(expected = "input schema outside the envelope's fragment")]
    fn building_an_envelope_outside_the_fragment_fails() {
        envelope(&json!({"type":"array","contains":{"maximum":1},"maxContains":1}));
    }
}
