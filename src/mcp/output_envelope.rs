//! The small output schema a tool advertises by default (#1590, owner ruling 2026-12-07).
//!
//! Code-mode MCP clients turn each `outputSchema` into a type the model reads, so the full,
//! closed schemas cost model context. By default `tools/list` advertises an open envelope
//! derived from the full schema instead: the shared top-level fields, `data` included, each
//! typed loosely, and `data`'s top-level keys, each typed loosely too (#1698, owner ruling
//! 2026-12-14, amending #1673's flat `data`): an agent sees which fields an answer has, and
//! the full schemas and the contract hold what is inside them. Bookkeeping keys
//! (`UNADVERTISED_DATA_KEYS`) are left out of the advertised list (owner, 2026-12-15): answers
//! still carry them and the full schemas describe them. It has no `$defs`, `$ref`,
//! `oneOf` or nested schemas, and it accepts every instance the full schema accepts. Each
//! loose type is the union of the coarse JSON types the full schema allows there (an integer
//! is a number), with an array's item types; where that can't be read from `type`, `const`,
//! `enum`, a local `$ref`, `oneOf` or `anyOf`, it is any value.
//! The full schemas stay in `catalog::entries()` (`trellis mcp --full-output-schemas`).
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;

/// The top-level envelope fields an advertised schema names, when the full schema has them.
pub const FIELDS: [&str; 9] = [
    "schemaVersion",
    "requestId",
    "catchingUp",
    "evidenceBasis",
    // `trellis_explore` spells its basis `basis` (#1584).
    "basis",
    "partial",
    "truncated",
    "data",
    "error",
];

/// `data` keys the advertised envelope leaves out (#1698, the owner's trimmed variant,
/// 2026-12-15): coverage, document, provenance, basis and version bookkeeping that every
/// answer of a tool carries and an agent rarely projects. Answers still carry them, the full
/// schemas describe them, and the envelope stays open, so they still validate. Every key a
/// real answer's `data` has must be advertised or listed here (the schema tests check it), so
/// a new key can't go unadvertised by accident.
pub const UNADVERTISED_DATA_KEYS: [&str; 17] = [
    "coverage",
    "coverageDiagnostics",
    "scopeCoverage",
    "documents",
    "semanticDocuments",
    "semanticDocumentStatus",
    "provenance",
    "semanticBases",
    "semanticProducers",
    "partialFiles",
    "indexGeneration",
    "indexRevision",
    "referencesVersion",
    "rulesVersion",
    "rulesDiffVersion",
    "rulesForVersion",
    "metricsVersion",
];

/// JSON types as bits, in the order a loose type lists them.
const TYPES: [(u8, &str); 7] = [
    (1, "null"),
    (2, "boolean"),
    (4, "object"),
    (8, "array"),
    (16, "number"),
    (32, "integer"),
    (64, "string"),
];
const OBJECT: u8 = 4;
const ARRAY: u8 = 8;
const NUMBER: u8 = 16;
const INTEGER: u8 = 32;
/// A nesting bound for `$ref` chains; past it a type is any value, which stays a superset.
const DEPTH: u32 = 32;
/// The schema that accepts anything.
static ANY: Value = Value::Bool(true);

/// The advertised envelope of a full, self-contained tool output schema.
pub fn envelope(full: &Value) -> Value {
    let schema = Schema {
        defs: full.get("$defs").and_then(Value::as_object),
    };
    let top = schema.properties(&[full], 0);
    let mut properties = Map::new();
    for field in FIELDS {
        let Some(found) = top.keys.get(field) else {
            continue;
        };
        let loose = if field == "data" {
            schema.data(found)
        } else {
            schema.loose(found)
        };
        properties.insert(field.to_owned(), loose);
    }
    json!({"type":"object","properties":properties})
}

/// Every key an object instance may carry, each with the schemas one of which it satisfies.
/// A key that isn't listed is allowed, with any value, only when `open`.
struct Properties<'a> {
    keys: BTreeMap<&'a str, Vec<&'a Value>>,
    open: bool,
}

struct Schema<'a> {
    defs: Option<&'a Map<String, Value>>,
}

impl<'a> Schema<'a> {
    fn resolve(&self, reference: &str) -> Option<&'a Value> {
        self.defs?.get(reference.strip_prefix("#/$defs/")?)
    }

    /// The JSON types an instance may have; `None` is any type.
    fn types(&self, schema: &'a Value, depth: u32) -> Option<u8> {
        let object = match schema {
            Value::Bool(accepts) => return if *accepts { None } else { Some(0) },
            Value::Object(object) if depth < DEPTH => object,
            _ => return None,
        };
        if let Some(declared) = object.get("type") {
            let names: Vec<&Value> = match declared {
                Value::Array(names) => names.iter().collect(),
                name => vec![name],
            };
            return names.into_iter().try_fold(0, |bits, name| {
                let name = name.as_str()?;
                Some(bits | TYPES.iter().find(|(_, known)| *known == name)?.0)
            });
        }
        if let Some(value) = object.get("const") {
            return Some(type_of(value));
        }
        if let Some(values) = object.get("enum").and_then(Value::as_array) {
            return Some(values.iter().fold(0, |bits, value| bits | type_of(value)));
        }
        if let Some(reference) = object.get("$ref").and_then(Value::as_str) {
            return self.types(self.resolve(reference)?, depth + 1);
        }
        let branches = branches(object)?;
        branches.iter().try_fold(0, |bits, branch| {
            Some(bits | self.types(branch, depth + 1)?)
        })
    }

    /// The JSON types of the items of an array instance; `None` is any type.
    fn item_types(&self, schema: &'a Value, depth: u32) -> Option<u8> {
        let Value::Object(object) = schema else {
            return None;
        };
        if depth >= DEPTH || object.contains_key("prefixItems") {
            return None;
        }
        if let Some(items) = object.get("items") {
            return self.types(items, depth + 1);
        }
        if let Some(reference) = object.get("$ref").and_then(Value::as_str) {
            return self.item_types(self.resolve(reference)?, depth + 1);
        }
        let mut bits = 0;
        for branch in branches(object)? {
            if self
                .types(branch, depth + 1)
                .is_none_or(|types| types & ARRAY != 0)
            {
                bits |= self.item_types(branch, depth + 1)?;
            }
        }
        Some(bits)
    }

    /// The keys of an object instance that satisfies at least one of `schemas`.
    fn properties(&self, schemas: &[&'a Value], depth: u32) -> Properties<'a> {
        let mut alternatives = Vec::new();
        for schema in schemas {
            // A branch that admits no object contributes no keys.
            if self
                .types(schema, depth)
                .is_some_and(|types| types & OBJECT == 0)
            {
                continue;
            }
            alternatives.push(self.object_properties(schema, depth));
        }
        let mut merged = Properties {
            keys: BTreeMap::new(),
            open: alternatives.iter().any(|alternative| alternative.open),
        };
        let names: std::collections::BTreeSet<&str> = alternatives
            .iter()
            .flat_map(|alternative| alternative.keys.keys().copied())
            .collect();
        for name in names {
            let mut found = Vec::new();
            for alternative in &alternatives {
                match alternative.keys.get(name) {
                    Some(schemas) => found.extend(schemas),
                    // An open alternative accepts this key with any value.
                    None if alternative.open => found.push(&ANY),
                    None => {}
                }
            }
            merged.keys.insert(name, found);
        }
        merged
    }

    fn object_properties(&self, schema: &'a Value, depth: u32) -> Properties<'a> {
        let open = || Properties {
            keys: BTreeMap::new(),
            open: true,
        };
        let object = match schema {
            Value::Object(object) if depth < DEPTH => object,
            Value::Bool(false) => {
                return Properties {
                    keys: BTreeMap::new(),
                    open: false,
                };
            }
            _ => return open(),
        };
        if let Some(Value::Object(properties)) = object.get("properties") {
            return Properties {
                keys: properties
                    .iter()
                    .map(|(name, schema)| (name.as_str(), vec![schema]))
                    .collect(),
                open: object.get("additionalProperties") != Some(&Value::Bool(false))
                    || object.contains_key("patternProperties"),
            };
        }
        if let Some(reference) = object.get("$ref").and_then(Value::as_str) {
            return match self.resolve(reference) {
                Some(target) => self.properties(&[target], depth + 1),
                None => open(),
            };
        }
        match branches(object) {
            Some(branches) => {
                let branches: Vec<&Value> = branches.iter().collect();
                self.properties(&branches, depth + 1)
            }
            None => open(),
        }
    }

    /// `{type}` for the union of `schemas`, with `items:{type}` when it may be an array.
    fn loose(&self, schemas: &[&'a Value]) -> Value {
        let Some(types) = union(schemas, |schema| self.types(schema, 0)) else {
            return json!({});
        };
        let Some(mut loose) = type_keyword(types) else {
            return json!({});
        };
        if types & ARRAY != 0 {
            let arrays: Vec<&Value> = schemas
                .iter()
                .copied()
                .filter(|schema| self.types(schema, 0).is_none_or(|t| t & ARRAY != 0))
                .collect();
            let items = union(&arrays, |schema| self.item_types(schema, 0));
            if let Some(items) = items.and_then(type_keyword) {
                loose["items"] = items;
            }
        }
        loose
    }

    /// `data`: its loose type, with each top-level key an object instance may carry typed
    /// loosely (#1698), except `UNADVERTISED_DATA_KEYS`. An object whose keys can't be read
    /// stays `{type}` alone.
    fn data(&self, schemas: &[&'a Value]) -> Value {
        let mut data = self.loose(schemas);
        let mut keys = self.properties(schemas, 0).keys;
        keys.retain(|name, _| !UNADVERTISED_DATA_KEYS.contains(name));
        if !keys.is_empty() {
            let properties: Map<String, Value> = keys
                .iter()
                .map(|(name, found)| ((*name).to_owned(), self.loose(found)))
                .collect();
            data["properties"] = Value::Object(properties);
        }
        data
    }
}

fn branches(object: &Map<String, Value>) -> Option<&Vec<Value>> {
    object
        .get("oneOf")
        .or_else(|| object.get("anyOf"))
        .and_then(Value::as_array)
}

fn union(schemas: &[&Value], mut types: impl FnMut(&Value) -> Option<u8>) -> Option<u8> {
    schemas
        .iter()
        .try_fold(0, |bits, schema| Some(bits | types(schema)?))
}

fn type_of(value: &Value) -> u8 {
    match value {
        Value::Null => 1,
        Value::Bool(_) => 2,
        Value::Object(_) => OBJECT,
        Value::Array(_) => ARRAY,
        Value::Number(number) if number.is_i64() || number.is_u64() => INTEGER,
        Value::Number(_) => NUMBER,
        Value::String(_) => 64,
    }
}

/// `{"type": name}` or `{"type": [names]}`; `None` when no type is possible.
fn type_keyword(mut types: u8) -> Option<Value> {
    // Every integer is a number, and the coarse type says number (#1698): a code-mode
    // renderer writes an `@integer` comment line for each integer.
    if types & INTEGER != 0 {
        types = (types & !INTEGER) | NUMBER;
    }
    let names: Vec<&str> = TYPES
        .iter()
        .filter(|(bit, _)| types & bit != 0)
        .map(|(_, name)| *name)
        .collect();
    match names.as_slice() {
        [] => None,
        [name] => Some(json!({"type":name})),
        _ => Some(json!({"type":names})),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn success_and_failure_branches_become_one_open_envelope() {
        let full = json!({"type":"object","$defs":{
            "UInt":{"type":"integer","minimum":0},
            "Basis":{"type":"object","additionalProperties":false,
                "properties":{"indexRevision":{"$ref":"#/$defs/UInt"}}},
            "Row":{"type":"object","additionalProperties":false,
                "properties":{"name":{"type":"string"}}},
            "Failure":{"type":"object","additionalProperties":false,"properties":{
                "schemaVersion":{"const":1},"requestId":{"type":["string","integer"]},
                "workspace":{"type":"string"},
                "error":{"type":"object","properties":{"code":{"enum":["a","b"]}}}}}},
            "oneOf":[
                {"type":"object","additionalProperties":false,"properties":{
                    "schemaVersion":{"const":1},"requestId":{"type":["string","integer"]},
                    "catchingUp":{"type":"boolean"},
                    "evidenceBasis":{"anyOf":[{"$ref":"#/$defs/Basis"},{"type":"null"}]},
                    "partial":{"type":"boolean"},"truncated":{"type":"boolean"},
                    "data":{"type":"object","additionalProperties":false,"properties":{
                        "rows":{"type":"array","items":{"$ref":"#/$defs/Row"}},
                        "names":{"type":"array","items":{"enum":["x","y"]}},
                        "count":{"$ref":"#/$defs/UInt"},
                        "ratio":{"oneOf":[{"type":"number"},{"$ref":"#/$defs/UInt"}]},
                        "tag":{"enum":["one",2,null]},
                        "page":{"type":["object","null"]}}}}},
                {"$ref":"#/$defs/Failure"}]});
        assert_eq!(
            envelope(&full),
            json!({"type":"object","properties":{
                "schemaVersion":{"type":"number"},
                "requestId":{"type":["number","string"]},
                "catchingUp":{"type":"boolean"},
                "evidenceBasis":{"type":["null","object"]},
                "partial":{"type":"boolean"},
                "truncated":{"type":"boolean"},
                // #1698: `data`'s top-level keys, each with its coarse type and no deeper.
                "data":{"type":"object","properties":{
                    "rows":{"type":"array","items":{"type":"object"}},
                    "names":{"type":"array","items":{"type":"string"}},
                    "count":{"type":"number"},
                    "ratio":{"type":"number"},
                    "tag":{"type":["null","number","string"]},
                    "page":{"type":["null","object"]}}},
                "error":{"type":"object"}}})
        );
    }

    /// Each named field is the union of the coarse JSON types its schemas allow, read through
    /// `const`, `enum`, local `$ref`s, `oneOf` and `anyOf`, with `items` for an array; an
    /// integer is a number.
    #[test]
    fn loose_types_are_the_union_of_the_allowed_types() {
        let defs = json!({"UInt":{"type":"integer","minimum":0},
            "Row":{"type":"object","properties":{"name":{"type":"string"}}}});
        let schema = Schema {
            defs: defs.as_object(),
        };
        for (full, loose) in [
            (
                json!({"type":"array","items":{"$ref":"#/$defs/Row"}}),
                json!({"type":"array","items":{"type":"object"}}),
            ),
            (
                json!({"type":"array","items":{"enum":["x","y"]}}),
                json!({"type":"array","items":{"type":"string"}}),
            ),
            (json!({"$ref":"#/$defs/UInt"}), json!({"type":"number"})),
            (
                json!({"oneOf":[{"type":"number"},{"$ref":"#/$defs/UInt"}]}),
                json!({"type":"number"}),
            ),
            (
                json!({"enum":["one",2,null]}),
                json!({"type":["null","number","string"]}),
            ),
            (
                json!({"type":["object","null"]}),
                json!({"type":["null","object"]}),
            ),
        ] {
            assert_eq!(schema.loose(&[&full]), loose, "{full}");
        }
    }

    /// Wherever the full schema could allow a value the envelope can't type, the envelope
    /// allows any value: an open alternative, `prefixItems`, a non-local `$ref`, `allOf`.
    #[test]
    fn what_cannot_be_typed_is_any_value() {
        let full = json!({"type":"object","oneOf":[
            {"type":"object","additionalProperties":false,"properties":{
                "partial":{"type":"string"},
                "truncated":{"type":"array","prefixItems":[{"type":"string"}],
                    "items":{"type":"integer"}},
                "requestId":{"$ref":"https://example.com/schema"},
                "catchingUp":{"allOf":[{"type":"string"}]}}},
            {"type":"object","properties":{"error":{"type":"boolean"}}}]});
        assert_eq!(
            envelope(&full),
            json!({"type":"object","properties":{
                "requestId":{},
                "catchingUp":{},
                "partial":{},
                "truncated":{},
                "error":{"type":"boolean"}}})
        );
        // Closed on both sides, a field one alternative lacks keeps the other's type.
        let closed = json!({"type":"object","oneOf":[
            {"type":"object","additionalProperties":false,"properties":{
                "truncated":{"type":"array","prefixItems":[{"type":"string"}]}}},
            {"type":"object","additionalProperties":false,"properties":{
                "data":{"anyOf":[{"type":"null"},{"type":"object","additionalProperties":false,
                    "properties":{"items":{"type":"array"}}}]}}}]});
        assert_eq!(
            envelope(&closed),
            json!({"type":"object","properties":{
                "truncated":{"type":"array"},
                "data":{"type":["null","object"],"properties":{"items":{"type":"array"}}}}})
        );
    }

    /// Every tool's envelope is small, flat and still an object schema.
    #[test]
    fn catalog_envelopes_have_no_definitions_references_or_unions() {
        fn flat(value: &Value) {
            match value {
                Value::Object(object) => {
                    for key in ["$defs", "$ref", "oneOf", "anyOf", "allOf", "if", "const"] {
                        assert!(!object.contains_key(key), "{key}");
                    }
                    assert_ne!(object.get("additionalProperties"), Some(&json!(false)));
                    object.values().for_each(flat);
                }
                Value::Array(values) => values.iter().for_each(flat),
                _ => {}
            }
        }
        let mut excluded_seen = std::collections::BTreeSet::new();
        for tool in crate::mcp::catalog::entries() {
            let full = &tool["outputSchema"];
            let schema = Schema {
                defs: full.get("$defs").and_then(Value::as_object),
            };
            let top = schema.properties(&[full], 0);
            let all = schema.properties(&top.keys["data"], 0).keys;
            excluded_seen.extend(
                all.keys()
                    .filter(|name| UNADVERTISED_DATA_KEYS.contains(name))
                    .map(|name| (*name).to_owned()),
            );
            let advertised = envelope(full);
            flat(&advertised);
            assert_eq!(advertised["type"], "object");
            // #1698: `data` names its top-level keys, each a coarse type and nothing deeper.
            let data = &advertised["properties"]["data"];
            assert_eq!(data["type"], "object", "{}", tool["name"]);
            let keys = data["properties"].as_object().expect("data keys");
            assert!(!keys.is_empty(), "{}", tool["name"]);
            // Every key is advertised unless it is on the exclusion list.
            for name in all.keys() {
                assert_eq!(
                    keys.contains_key(*name),
                    !UNADVERTISED_DATA_KEYS.contains(name),
                    "{}: {name}",
                    tool["name"]
                );
            }
            for (key, loose) in keys {
                assert!(
                    loose["type"].is_string() || loose["type"].is_array(),
                    "{key}"
                );
                for nested in loose.as_object().unwrap().keys() {
                    assert!(
                        matches!(nested.as_str(), "type" | "items"),
                        "{key}: {nested}"
                    );
                }
                assert!(!loose.to_string().contains("integer"), "{key}");
            }
            for field in ["schemaVersion", "requestId", "error"] {
                assert!(
                    advertised["properties"].get(field).is_some(),
                    "{}: {field}",
                    tool["name"]
                );
            }
        }
        // The exclusion list names only keys some tool's `data` has.
        let listed: std::collections::BTreeSet<String> = UNADVERTISED_DATA_KEYS
            .iter()
            .map(|name| (*name).to_owned())
            .collect();
        assert_eq!(excluded_seen, listed);
    }
}
