//! #1682: the advertised input schemas drop patterns and length and range bounds, and the
//! server still enforces every one of them.
//!
//! For each tool, a few hand-written valid calls between them set every property. From the full
//! input schema this generates, for every bound keyword, a call that breaks that bound: a
//! string one byte over `maxLength`, an integer one past `maximum`, a value its `pattern`
//! refuses, and so on. Each valid call must pass `tools::check` and each broken one must fail
//! it, and every bound keyword in every full input schema must be broken by at least one call.
//! The cases are blessed into `tests/fixtures/mcp/input-cases.json` (`tools/bless-mcp-fixtures`)
//! with the code the server answers and each tool's full and advertised input schema, and the
//! node catalog test checks them with Ajv: the full schema accepts the valid calls and refuses
//! the broken ones, and the advertised schema accepts all of them.
use super::catalog::{OutputSchemas, ToolSet, advertised};
use super::input_envelope::BOUNDS;
use super::tools::check_in;
use serde_json::{Value, json};
use std::collections::BTreeSet;

/// One step from a value to a value inside it.
#[derive(Clone, Debug)]
enum Step {
    Key(String),
    /// The first item of an array.
    First,
}

/// One bound keyword of a full input schema, with where it applies in a call.
struct Site<'a> {
    /// JSON pointer to the keyword in the schema.
    pointer: String,
    keyword: &'static str,
    /// The schema object that holds the keyword.
    node: &'a Value,
    path: Vec<Step>,
    /// The bound applies only where each of these schemas, a `oneOf`/`anyOf` branch or the
    /// `if` of a `then`, matches the call's value at its path.
    gates: Vec<(Vec<Step>, &'a Value)>,
}

fn resolve<'a>(root: &'a Value, reference: &str) -> (&'a Value, String) {
    let name = reference
        .strip_prefix("#/$defs/")
        .unwrap_or_else(|| panic!("non-local $ref {reference}"));
    (&root["$defs"][name], format!("/$defs/{name}"))
}

fn sites<'a>(
    root: &'a Value,
    node: &'a Value,
    pointer: String,
    path: Vec<Step>,
    gates: Vec<(Vec<Step>, &'a Value)>,
    out: &mut Vec<Site<'a>>,
) {
    let Some(object) = node.as_object() else {
        return;
    };
    assert!(
        path.len() < 16,
        "input schema nests too deeply at {pointer}"
    );
    for keyword in BOUNDS {
        if object.contains_key(keyword) {
            out.push(Site {
                pointer: format!("{pointer}/{keyword}"),
                keyword,
                node,
                path: path.clone(),
                gates: gates.clone(),
            });
        }
    }
    if let Some(reference) = object.get("$ref").and_then(Value::as_str) {
        let (def, at) = resolve(root, reference);
        sites(root, def, at, path.clone(), gates.clone(), out);
    }
    if let Some(properties) = object.get("properties").and_then(Value::as_object) {
        for (key, property) in properties {
            let mut inner = path.clone();
            inner.push(Step::Key(key.clone()));
            let at = format!("{pointer}/properties/{key}");
            sites(root, property, at, inner, gates.clone(), out);
        }
    }
    if let Some(items) = object.get("items") {
        let mut inner = path.clone();
        inner.push(Step::First);
        sites(
            root,
            items,
            format!("{pointer}/items"),
            inner,
            gates.clone(),
            out,
        );
    }
    if let Some(branches) = object.get("allOf").and_then(Value::as_array) {
        for (index, branch) in branches.iter().enumerate() {
            let at = format!("{pointer}/allOf/{index}");
            sites(root, branch, at, path.clone(), gates.clone(), out);
        }
    }
    for keyword in ["oneOf", "anyOf"] {
        for (index, branch) in object
            .get(keyword)
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .enumerate()
        {
            let mut gated = gates.clone();
            gated.push((path.clone(), branch));
            let at = format!("{pointer}/{keyword}/{index}");
            sites(root, branch, at, path.clone(), gated, out);
        }
    }
    if let (Some(condition), Some(then)) = (object.get("if"), object.get("then")) {
        let mut gated = gates.clone();
        gated.push((path.clone(), condition));
        sites(root, then, format!("{pointer}/then"), path, gated, out);
    }
}

/// Every bound keyword of a schema outside `not` and `if`, which the envelope keeps.
fn bound_pointers(node: &Value, pointer: &str, out: &mut BTreeSet<String>) {
    match node {
        Value::Object(object) => {
            for (key, value) in object {
                let at = format!("{pointer}/{key}");
                // Property and definition names are not keywords.
                let in_map = pointer.ends_with("/properties") || pointer.ends_with("/$defs");
                if !in_map && BOUNDS.contains(&key.as_str()) {
                    out.insert(at.clone());
                }
                if in_map || !matches!(key.as_str(), "not" | "if" | "const" | "enum" | "default") {
                    bound_pointers(value, &at, out);
                }
            }
        }
        Value::Array(items) => {
            for (index, item) in items.iter().enumerate() {
                bound_pointers(item, &format!("{pointer}/{index}"), out);
            }
        }
        _ => {}
    }
}

/// Whether `value` meets the `required`, `const`, `enum` and `properties` of `schema` (and of
/// a definition it references): enough to tell a branch or an `if` of the catalog's inputs.
fn matches(root: &Value, schema: &Value, value: &Value) -> bool {
    let Some(object) = schema.as_object() else {
        return true;
    };
    if let Some(reference) = object.get("$ref").and_then(Value::as_str)
        && !matches(root, resolve(root, reference).0, value)
    {
        return false;
    }
    if object
        .get("const")
        .is_some_and(|constant| constant != value)
        || object
            .get("enum")
            .and_then(Value::as_array)
            .is_some_and(|values| !values.contains(value))
    {
        return false;
    }
    let required = object.get("required").and_then(Value::as_array);
    if required
        .into_iter()
        .flatten()
        .any(|key| value.get(key.as_str().unwrap()).is_none())
    {
        return false;
    }
    object
        .get("properties")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .all(|(key, property)| {
            value
                .get(key)
                .is_none_or(|inner| matches(root, property, inner))
        })
}

fn at<'v>(value: &'v Value, path: &[Step]) -> Option<&'v Value> {
    path.iter().try_fold(value, |value, step| match step {
        Step::Key(key) => value.get(key),
        Step::First => value.get(0),
    })
}

fn at_mut<'v>(value: &'v mut Value, path: &[Step]) -> &'v mut Value {
    path.iter().fold(value, |value, step| match step {
        Step::Key(key) => &mut value[key.as_str()],
        Step::First => &mut value[0],
    })
}

/// A value the pattern refuses, for each pattern of the catalog's input schemas.
fn off_pattern(pattern: &str) -> &'static str {
    match pattern {
        // `Basis.indexGeneration`: a lowercase UUID that isn't all zeros.
        p if p.starts_with("^(?![0-]+$)") => "123E4567-E89B-42D3-A456-426614174000",
        "^sid:v1:[0-9a-f]{32}$" => "sid:v1:zz",
        "^[0-9a-f]{64}$" => "abc",
        // Checkout-relative paths: never `..`.
        p if p.starts_with("^(?![\\s\\S]*(?:^|/)\\.{1,2}") => "src/../a.rs",
        // `trellis_metrics.path`: empty or relative.
        p if p.starts_with("^(?:(?![\\s\\S])|(?!/)") => "/src",
        p if p.starts_with("^source-set:v1:") => "source-set:v1:zz",
        // External packages, by language and standard library.
        "^[A-Za-z_][A-Za-z0-9_-]*(?![\\s\\S])" => "-serde",
        "^[A-Za-z0-9._-]+:[A-Za-z0-9._-]+(?![\\s\\S])" => "no-group",
        "^(?![\\s\\S]*--)[a-z0-9](?:[a-z0-9-]*[a-z0-9])?(?![\\s\\S])" => "a--b",
        "^[A-Za-z_][A-Za-z0-9_]*(?![\\s\\S])" => "os.path",
        p if p.starts_with("^(?:(?![._])") => "_lodash",
        "^_?(?![._])[a-z0-9._-]+(?![\\s\\S])" => ".fs",
        other => panic!("no off-pattern value for {other}"),
    }
}

/// `current`, changed to break `site`'s bound alone.
fn broken(root: &Value, site: &Site, current: &Value) -> Value {
    let bound = &site.node[site.keyword];
    let count = |bound: &Value| bound.as_u64().unwrap() as usize;
    let items = |n: usize| -> Value {
        let first = &current[0];
        // A bound in a `then` sits beside its property's own schema, which says what the items are.
        let property = site.path.iter().fold(root, |node, step| {
            let node = match node.get("$ref").and_then(Value::as_str) {
                Some(reference) => resolve(root, reference).0,
                None => node,
            };
            match step {
                Step::Key(key) => &node["properties"][key.as_str()],
                Step::First => &node["items"],
            }
        });
        let choices = site.node["items"]["enum"]
            .as_array()
            .or_else(|| property["items"]["enum"].as_array());
        (0..n)
            .map(|index| match choices {
                Some(choices) => choices[index % choices.len()].clone(),
                None if index == 0 => first.clone(),
                None => json!(format!("{}{index}", first.as_str().unwrap())),
            })
            .collect()
    };
    match site.keyword {
        "maxLength" => json!("a".repeat(count(bound) + 1)),
        "minLength" => json!("a".repeat(count(bound) - 1)),
        "maximum" => json!(bound.as_u64().unwrap() + 1),
        "minimum" => json!(bound.as_i64().unwrap() - 1),
        "maxItems" => items(count(bound) + 1),
        "minItems" => items(count(bound) - 1),
        "uniqueItems" => json!([current[0], current[0]]),
        "pattern" => json!(off_pattern(bound.as_str().unwrap())),
        other => panic!("no broken value for {other}"),
    }
}

fn valid_calls(tool: &str) -> Vec<Value> {
    let basis = json!({"indexGeneration":"123e4567-e89b-42d3-a456-426614174000","indexRevision":7});
    let sid = format!("sid:v1:{}", "a".repeat(32));
    let identity =
        json!({"sourceSetId":"app","language":"rust","path":"src/a.rs","sid":sid.clone()});
    let common = json!({"schemaVersion":1,"workspace":"/checkout","expectedBasis":basis.clone()});
    let with = |fields: Value| {
        let mut call = common.clone();
        call.as_object_mut()
            .unwrap()
            .extend(fields.as_object().unwrap().clone());
        call
    };
    let selectors = |fields: Value| {
        [
            json!({"symbolId":sid.clone()}),
            json!({"lookupKey":"src/a.rs::f"}),
        ]
        .into_iter()
        .map(|selector| {
            let mut call = with(fields.clone());
            call.as_object_mut()
                .unwrap()
                .extend(selector.as_object().unwrap().clone());
            call
        })
        .collect::<Vec<_>>()
    };
    match tool {
        "trellis_workspace_describe" => vec![json!({"schemaVersion":1,"workspace":"/checkout",
            "coverageDocuments":{"language":"rust","limit":5,"offset":3}})],
        "trellis_find_symbols" => vec![
            with(json!({"query":"a","limit":5,"compact":true,"app":"app"})),
            with(json!({"lookupKey":"src/a.rs::f","limit":5,"app":"app"})),
        ],
        "trellis_search_symbols" => {
            vec![with(
                json!({"query":"a","limit":5,"role":"test","compact":true,"app":"app"}),
            )]
        }
        "trellis_declaration" => selectors(json!({"includeBody":true})),
        "trellis_outgoing_calls" => selectors(
            json!({"limit":5,"offset":3,"semanticProducerId":"scip","compact":true,"includeExternal":true}),
        ),
        "trellis_incoming_calls" => selectors(
            json!({"limit":5,"offset":3,"semanticProducerId":"scip","compact":true,"includeElsewhere":true}),
        ),
        "trellis_read_source" => vec![with(json!({"path":"src/a.rs","startLine":1,"endLine":2,
            "expectedContentHash":"a".repeat(64)}))],
        "trellis_call_graph" => selectors(json!({"app":"app","compact":true,"depth":2,
            "direction":"callers","includeExternal":true,"includeTests":true,"maxCalls":10,
            "maxNodes":8,"semanticProducerId":"scip"})),
        "trellis_references" => vec![with(json!({"app":"app","depth":2,"groupBy":"directory",
            "limit":5,"offset":3,"paths":["src/**"],"prefix":"src"}))],
        "trellis_rules_check" => vec![with(json!({"app":"app","compact":true,"limit":5,
            "offset":3,"paths":["src/**"],"status":["deviates"]}))],
        "trellis_rules_explain" => {
            let external = [
                ("rust", false, "serde"),
                ("rust", true, "std"),
                ("java", false, "org.slf4j:slf4j-api"),
                ("java", true, "java"),
                ("python", false, "requests"),
                ("python", true, "os"),
                ("javascript", false, "lodash"),
                ("typescript", true, "fs"),
            ]
            .map(|(language, standard_library, package)| {
                json!({"kind":"externalPackage","sourceSetId":"app","language":language,
                    "package":package,"standardLibrary":standard_library})
            });
            let endpoint = json!({"kind":"endpoint","method":"GET","pathTemplate":"/a"});
            [identity.clone(), endpoint]
                .into_iter()
                .chain(external)
                .map(|destination| {
                    with(json!({"rule":"rule-a","target":identity.clone(),
                        "destination":destination,"compact":true,"groupBy":"declaration",
                        "limit":5,"offset":3}))
                })
                .collect()
        }
        "trellis_show" => {
            let mut calls = selectors(json!({"view":"sequence"}));
            calls.push(with(json!({"view":"source","path":"src/a.rs","line":3})));
            calls
        }
        SHOW_TARGETS => vec![
            with(json!({"target":"src/a.rs::f","kind":"symbol","view":"class"})),
            with(json!({"target":"src/a.rs","kind":"file","view":"source","line":3})),
        ],
        "trellis_endpoints" => vec![with(json!({"app":"app","limit":5,"method":"GET",
            "offset":3,"pathTemplate":"/a"}))],
        "trellis_rules_diff" => [json!({"base":basis.clone()}), json!({"patch":"diff"})]
            .into_iter()
            .map(|selector| {
                let mut call = with(json!({"limit":5,"offset":3,"paths":["src/**"]}));
                call.as_object_mut()
                    .unwrap()
                    .extend(selector.as_object().unwrap().clone());
                call
            })
            .collect(),
        "trellis_rules_for" => {
            vec![json!({"schemaVersion":1,"workspace":"/checkout","paths":["src/a.rs","src/b.rs"]})]
        }
        "trellis_metrics" => vec![
            with(
                json!({"metric":"loc","app":"app","limit":5,"min":1,"offset":3,"role":"test",
                "scope":"revision"}),
            ),
            with(json!({"metric":"loc","scope":"directory","path":"src",
                "sourceSetId":format!("source-set:v1:path-{}", "a".repeat(64))})),
        ],
        "trellis_explore" => vec![
            with(json!({"target":"f","kind":"symbol",
                "aspects":["callers"],"paths":["src"],"detail":"full","limit":5,"offset":3})),
            with(
                json!({"target":".","kind":"workspace","aspects":["metrics"],
                "metric":"parameters","offset":3}),
            ),
            with(json!({"target":"src","kind":"directory","aspects":["structure"],"depth":2})),
        ],
        "trellis_search" => vec![
            with(json!({"query":"q","match":"auto","role":"test","app":"app","limit":5})),
            with(json!({"query":"q","match":"name"})),
        ],
        other => panic!("no valid calls for {other}"),
    }
}

/// The default set's `trellis_show` (#1869), which shares its name with #818's.
const SHOW_TARGETS: &str = "trellis_show target";

/// The valid and broken calls of every tool, each with the server's answer.
fn cases() -> Value {
    let mut schemas = serde_json::Map::new();
    let mut valid = Vec::new();
    let mut invalid = Vec::new();
    let listed = [ToolSet::Classic, ToolSet::Default]
        .into_iter()
        .flat_map(|set| {
            advertised(OutputSchemas::Full, set)
                .into_iter()
                .map(move |entry| (set, entry))
        });
    for (set, entry) in listed {
        let name = entry["name"].as_str().unwrap();
        let tool = match name {
            "trellis_show" if set.shows_targets() => SHOW_TARGETS,
            _ => name,
        };
        let schema = &entry["inputSchema"];
        schemas.insert(
            tool.to_owned(),
            json!({"full":schema,"advertised":super::input_envelope::envelope(schema)}),
        );
        let calls = valid_calls(tool);
        for call in &calls {
            assert_eq!(check_in(name, Some(call), set), Ok(()), "{tool} {call}");
            valid.push(json!({"tool":tool,"arguments":call}));
        }
        let mut found = Vec::new();
        sites(
            schema,
            schema,
            String::new(),
            Vec::new(),
            Vec::new(),
            &mut found,
        );
        let mut covered = BTreeSet::new();
        for site in &found {
            // The first valid call the bound applies to.
            let Some((call, current)) = calls.iter().find_map(|call| {
                let current = at(call, &site.path)?;
                let gated = site.gates.iter().all(|(path, gate)| {
                    at(call, path).is_some_and(|value| matches(schema, gate, value))
                });
                gated.then_some((call, current))
            }) else {
                continue;
            };
            let mut arguments = call.clone();
            *at_mut(&mut arguments, &site.path) = broken(schema, site, current);
            covered.insert(site.pointer.clone());
            let rejection = check_in(name, Some(&arguments), set)
                .expect_err(&format!("{tool} accepts {arguments} ({})", site.pointer));
            invalid.push(
                json!({"tool":tool,"keyword":site.keyword,"pointer":site.pointer,
                "arguments":arguments,"code":rejection.code}),
            );
        }
        let mut bounds = BTreeSet::new();
        bound_pointers(schema, "", &mut bounds);
        let missed: Vec<_> = bounds.difference(&covered).collect();
        assert!(missed.is_empty(), "{tool}: no call breaks {missed:?}");
    }
    // #1682 review: bounds that alone tell `oneOf` alternatives apart. The node test checks the
    // full and advertised schemas both accept these calls.
    let overlapping = super::input_envelope::tests::overlapping();
    let overlap = json!({"full":overlapping,
        "advertised":super::input_envelope::envelope(&overlapping),
        "valid":[{"a":"x","n":4,"e":"p"},{"a":"x","n":1,"e":"q"}]});
    json!({"schemas":schemas,"valid":valid,"invalid":invalid,"overlap":overlap})
}

/// A string longer than 64 bytes of one repeated character is written as
/// `{"$repeat":[<character>, <count>]}`, which the node test expands, so the fixture stays small.
fn folded(value: Value) -> Value {
    match value {
        Value::String(text) if text.len() > 64 => {
            let mut chars = text.chars();
            let first = chars.next().unwrap();
            if chars.all(|c| c == first) {
                json!({"$repeat":[first.to_string(), text.chars().count()]})
            } else {
                Value::String(text)
            }
        }
        Value::Array(items) => items.into_iter().map(folded).collect(),
        Value::Object(object) => object.into_iter().map(|(k, v)| (k, folded(v))).collect(),
        other => other,
    }
}

#[test]
fn every_dropped_bound_is_still_enforced() {
    let cases = folded(cases());
    let path = format!(
        "{}/tests/fixtures/mcp/input-cases.json",
        env!("CARGO_MANIFEST_DIR")
    );
    if std::env::var_os("TRELLIS_BLESS_MCP_CATALOG").is_some() {
        std::fs::write(&path, serde_json::to_string_pretty(&cases).unwrap() + "\n").unwrap();
    } else {
        let golden: Value =
            serde_json::from_str(include_str!("../../tests/fixtures/mcp/input-cases.json"))
                .unwrap();
        assert_eq!(cases, golden, "rebless with tools/bless-mcp-fixtures");
    }
    // The advertised schemas leave every one of these bounds out.
    let envelopes = advertised(OutputSchemas::Envelope, ToolSet::Classic);
    for entry in envelopes
        .into_iter()
        .chain(advertised(OutputSchemas::Envelope, ToolSet::Default))
    {
        let mut left = BTreeSet::new();
        bound_pointers(&entry["inputSchema"], "", &mut left);
        assert!(left.is_empty(), "{}: {left:?}", entry["name"]);
    }
}
