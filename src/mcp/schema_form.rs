//! The published form of a full output schema (#1645): each definition inlined wherever that
//! makes the schema smaller.
//!
//! #836 moves a subschema repeated within one schema to `$defs` when that saves bytes. This is
//! the converse: a definition whose references cost more than its text, such as one referenced
//! once, is written in place of each bare `{"$ref":"#/$defs/<name>"}`. A bare local reference
//! to a definition validates exactly what the definition validates there, so the schema
//! accepts exactly the instances it accepted. The schemas as written, with every named
//! definition, stay in `catalog::authored()`.
use serde_json::{Map, Value};
use std::collections::BTreeMap;

const PREFIX: &str = "#/$defs/";

/// Inline, one at a time, the definition whose inlining saves the most bytes (ties by name),
/// until none saves any. A definition stays when it is referenced with sibling keywords or from
/// its own text. An emptied `$defs` goes.
pub fn inline_definitions(schema: &mut Value) {
    while let Some(name) = cheapest_inline(schema) {
        let body = schema["$defs"]
            .as_object_mut()
            .and_then(|defs| defs.remove(&name))
            .expect("chosen definition");
        replace(schema, &format!("{PREFIX}{name}"), &body);
    }
    if let Some(root) = schema.as_object_mut()
        && root
            .get("$defs")
            .and_then(Value::as_object)
            .is_some_and(Map::is_empty)
    {
        root.remove("$defs");
    }
}

/// How a definition is referenced: bare references, and whether any has sibling keywords.
#[derive(Default)]
struct Uses {
    bare: usize,
    pinned: bool,
}

fn cheapest_inline(schema: &Value) -> Option<String> {
    let defs = schema.get("$defs")?.as_object()?;
    let mut uses = BTreeMap::<&str, Uses>::new();
    count(schema, &mut uses);
    let mut best: Option<(usize, &str)> = None;
    for (name, body) in defs {
        let Some(use_) = uses.get(name.as_str()) else {
            continue;
        };
        if use_.pinned || use_.bare == 0 || references(body, name) {
            continue;
        }
        let size = serde_json::to_vec(body).expect("schema serializes").len();
        // `{"$ref":"#/$defs/<name>"}` at each use, and `"<name>":<body>,` in `$defs`.
        let reference = PREFIX.len() + name.len() + 11;
        let kept = use_.bare * reference + name.len() + 3 + size + 1;
        let inlined = use_.bare * size;
        if inlined < kept && best.is_none_or(|(saved, _)| kept - inlined > saved) {
            best = Some((kept - inlined, name));
        }
    }
    best.map(|(_, name)| name.to_owned())
}

fn count<'a>(value: &'a Value, uses: &mut BTreeMap<&'a str, Uses>) {
    match value {
        Value::Object(object) => {
            if let Some(name) = object
                .get("$ref")
                .and_then(Value::as_str)
                .and_then(|reference| reference.strip_prefix(PREFIX))
            {
                let use_ = uses.entry(name).or_default();
                if object.len() == 1 {
                    use_.bare += 1;
                } else {
                    use_.pinned = true;
                }
            }
            object.values().for_each(|child| count(child, uses));
        }
        Value::Array(items) => items.iter().for_each(|child| count(child, uses)),
        _ => {}
    }
}

fn references(value: &Value, name: &str) -> bool {
    match value {
        Value::Object(object) => {
            object
                .get("$ref")
                .and_then(Value::as_str)
                .and_then(|reference| reference.strip_prefix(PREFIX))
                == Some(name)
                || object.values().any(|child| references(child, name))
        }
        Value::Array(items) => items.iter().any(|child| references(child, name)),
        _ => false,
    }
}

fn replace(value: &mut Value, reference: &str, body: &Value) {
    match value {
        Value::Object(object) => {
            if object.len() == 1 && object.get("$ref").and_then(Value::as_str) == Some(reference) {
                *value = body.clone();
                return;
            }
            object
                .values_mut()
                .for_each(|child| replace(child, reference, body));
        }
        Value::Array(items) => items
            .iter_mut()
            .for_each(|child| replace(child, reference, body)),
        _ => {}
    }
}

/// `schema` with every local reference replaced by what it names, and no `$defs`: two schemas
/// with equal expansions validate exactly the same instances. A reference with sibling
/// keywords keeps them beside the expanded target, under `$ref`.
#[cfg(test)]
pub fn expanded(schema: &Value) -> Value {
    fn expand(value: &Value, defs: &Map<String, Value>, depth: usize) -> Value {
        assert!(depth < 64, "recursive definitions");
        match value {
            Value::Object(object) => {
                let mut out = Map::new();
                for (key, child) in object {
                    if key == "$ref" {
                        let name = child.as_str().and_then(|r| r.strip_prefix(PREFIX));
                        let target = name
                            .and_then(|name| defs.get(name))
                            .expect("a local reference to a definition");
                        if object.len() == 1 {
                            return expand(target, defs, depth + 1);
                        }
                        out.insert(key.clone(), expand(target, defs, depth + 1));
                    } else {
                        out.insert(key.clone(), expand(child, defs, depth));
                    }
                }
                Value::Object(out)
            }
            Value::Array(items) => Value::Array(
                items
                    .iter()
                    .map(|child| expand(child, defs, depth))
                    .collect(),
            ),
            other => other.clone(),
        }
    }
    let empty = Map::new();
    let defs = schema
        .get("$defs")
        .and_then(Value::as_object)
        .unwrap_or(&empty);
    let mut root = schema.clone();
    if let Some(object) = root.as_object_mut() {
        object.remove("$defs");
    }
    expand(&root, defs, 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn inlined(mut schema: Value) -> Value {
        let before = expanded(&schema);
        inline_definitions(&mut schema);
        assert_eq!(expanded(&schema), before);
        schema
    }

    #[test]
    fn a_definition_referenced_once_is_inlined_and_empty_defs_go() {
        assert_eq!(
            inlined(
                json!({"$defs":{"Row":{"type":"object","properties":{"n":{"type":"integer"}}}},
                "type":"object","properties":{"row":{"$ref":"#/$defs/Row"}}})
            ),
            json!({"type":"object","properties":{"row":{"type":"object",
                "properties":{"n":{"type":"integer"}}}}})
        );
    }

    #[test]
    fn a_repeated_definition_stays_when_references_are_cheaper() {
        let schema = json!({"$defs":{
                "UInt":{"type":"integer","minimum":0,"maximum":9_007_199_254_740_991_i64},
                "N":{"type":"null"}},
            "type":"object","properties":{
                "a":{"$ref":"#/$defs/UInt"},"b":{"$ref":"#/$defs/UInt"},
                "c":{"$ref":"#/$defs/N"},"d":{"$ref":"#/$defs/N"}}});
        // `N` costs more as a definition than written twice; `UInt` does not.
        assert_eq!(
            inlined(schema),
            json!({"$defs":{"UInt":{"type":"integer","minimum":0,"maximum":9_007_199_254_740_991_i64}},
                "type":"object","properties":{
                    "a":{"$ref":"#/$defs/UInt"},"b":{"$ref":"#/$defs/UInt"},
                    "c":{"type":"null"},"d":{"type":"null"}}})
        );
    }

    #[test]
    fn definitions_with_sibling_or_recursive_references_stay() {
        let schema = json!({"$defs":{
                "Basis":{"type":"object","properties":{"r":{"type":"integer"}}},
                "Tree":{"type":"array","items":{"$ref":"#/$defs/Tree"}}},
            "type":"object","properties":{
                "basis":{"$ref":"#/$defs/Basis","type":"object"},
                "tree":{"$ref":"#/$defs/Tree"}}});
        let mut same = schema.clone();
        inline_definitions(&mut same);
        assert_eq!(same, schema);
    }

    #[test]
    fn inlining_a_definition_inlines_it_inside_other_definitions_too() {
        assert_eq!(
            inlined(json!({"$defs":{
                    "Hash":{"type":"string","pattern":"^[0-9a-f]{64}$"},
                    "Doc":{"type":"object","properties":{"hash":{"$ref":"#/$defs/Hash"}}}},
                "oneOf":[{"$ref":"#/$defs/Doc"},{"type":"null"}]})),
            json!({"oneOf":[{"type":"object","properties":{"hash":
                {"type":"string","pattern":"^[0-9a-f]{64}$"}}},{"type":"null"}]})
        );
    }

    #[test]
    fn expansion_keeps_sibling_keywords_and_drops_only_the_root_defs() {
        let schema = json!({"$defs":{"B":{"type":"object"}},
            "properties":{"$defs":{"$ref":"#/$defs/B","title":"t"}}});
        assert_eq!(
            expanded(&schema),
            json!({"properties":{"$defs":{"$ref":{"type":"object"},"title":"t"}}})
        );
    }
}
