use super::*;
use protobuf::Message;
use serde_json::{Value, json};
use std::collections::BTreeMap;

/// `lib.rs`: a `vec!` call whose argument `make()` is a call descending into it, and a
/// definition the sidecar may not annotate.
const LIB: &str = "fn make() -> u8 { 1 }\nfn main() { let v = vec![make()]; }\n";
const OTHER: &str = "pub struct Point;\n";

fn sha(text: &str) -> String {
    crate::scip_raw::sha(text.as_bytes())
}

fn occurrence(range: Vec<i32>, symbol: &str, roles: i32) -> scip::types::Occurrence {
    let mut occurrence = scip::types::Occurrence::new();
    occurrence.range = range;
    occurrence.symbol = symbol.to_owned();
    occurrence.symbol_roles = roles;
    occurrence
}

/// Two documents: `src/lib.rs` (a definition of `make`, then its use inside `vec![..]`) and
/// `src/other.rs`.
fn scip() -> Vec<u8> {
    let mut lib = scip::types::Document::new();
    lib.relative_path = "src/lib.rs".to_owned();
    lib.occurrences = vec![
        occurrence(vec![0, 3, 7], "make().", 1),
        occurrence(vec![1, 25, 29], "make().", 0),
    ];
    let mut other = scip::types::Document::new();
    other.relative_path = "src/other.rs".to_owned();
    let mut index = scip::types::Index::new();
    index.documents = vec![lib, other];
    index.write_to_bytes().unwrap()
}

fn lib_entry() -> Value {
    json!({
        "path": "src/lib.rs", "sha256": sha(LIB), "status": "complete",
        "triggers": [{"kind": "fnLike", "range": [1, 20, 33], "macro": "vec!",
                      "annotated": null, "expansion": "complete", "descended": 1, "uses": 1,
                      "generated": 1, "members": 0, "unresolvedLocal": 0,
                      "unrepresentedCalls": 0}],
        "uses": [{"occurrence": 1, "range": [1, 25, 29], "call": true, "origin": "source",
                  "trigger": 0}],
        "generated": [{"symbol": "alloc/boxed/Box#new().", "call": true,
                       "origin": "definitionBody", "trigger": 0}],
        "members": [],
    })
}

fn other_entry() -> Value {
    json!({"path": "src/other.rs", "sha256": sha(OTHER), "status": "complete",
           "triggers": [], "uses": [], "generated": [], "members": []})
}

fn sidecar() -> Value {
    json!({"v": 1, "documents": [lib_entry(), other_entry()]})
}

struct Texts(BTreeMap<&'static str, &'static str>);

impl Documents for Texts {
    fn hash(&mut self, path: &str) -> anyhow::Result<Option<String>> {
        Ok(self.0.get(path).map(|text| sha(text)))
    }
    fn text(&mut self, path: &str) -> anyhow::Result<Vec<u8>> {
        Ok(self.0[path].as_bytes().to_vec())
    }
}

fn texts() -> Texts {
    Texts(BTreeMap::from([
        ("src/lib.rs", LIB),
        ("src/other.rs", OTHER),
    ]))
}

fn budget() -> Budget {
    Budget {
        bytes: 1 << 20,
        rows: 1000,
        memory: 1 << 30,
    }
}

fn check(value: &Value, writer: Writer) -> Result<Sidecar, Failure> {
    validate(
        &scip(),
        &serde_json::to_vec(value).unwrap(),
        writer,
        &mut texts(),
        &mut budget(),
    )
}

fn detail(value: &Value) -> String {
    match check(value, Writer::Driver) {
        Err(Failure::Invalid(detail)) => detail,
        other => panic!("expected an invalid sidecar, got {other:?}"),
    }
}

/// Apply `change` to a copy of the valid sidecar.
fn with(change: impl FnOnce(&mut Value)) -> Value {
    let mut value = sidecar();
    change(&mut value);
    value
}

#[test]
fn a_driver_sidecar_that_describes_its_artifact_validates() {
    let parsed = check(&sidecar(), Writer::Driver).unwrap();
    assert_eq!(parsed.documents.len(), 2);
    assert_eq!(parsed.documents[0].uses[0].occurrence, 1);
    assert!(parsed.documents[0].uses[0].call);
}

#[test]
fn a_trigger_field_format_1_does_not_name_is_invalid() {
    let value = with(|v| v["documents"][0]["triggers"][0]["unresolvedRefs"] = json!(2));
    assert_eq!(detail(&value), "closed format");
}

#[test]
fn missing_repeated_and_reordered_documents_are_invalid() {
    let missing = with(|v| {
        v["documents"].as_array_mut().unwrap().pop();
    });
    assert_eq!(detail(&missing), "document coverage");
    let repeated = with(|v| v["documents"][1] = lib_entry());
    assert_eq!(detail(&repeated), "document coverage");
    let reordered = json!({"v": 1, "documents": [other_entry(), lib_entry()]});
    assert_eq!(detail(&reordered), "document coverage");
}

#[test]
fn the_format_is_closed() {
    let unknown = with(|v| v["documents"][0]["extra"] = json!(1));
    assert_eq!(detail(&unknown), "closed format");
    let version = with(|v| v["v"] = json!(2));
    assert_eq!(detail(&version), "format version");
    let origin = with(|v| v["documents"][0]["generated"][0]["origin"] = json!("macro"));
    assert_eq!(detail(&origin), "closed format");
}

#[test]
fn an_entry_for_another_text_is_invalid() {
    let value = with(|v| v["documents"][1]["sha256"] = json!("0".repeat(64)));
    assert_eq!(detail(&value), "document hash");
}

#[test]
fn a_use_must_annotate_a_non_definition_occurrence_with_its_range() {
    let past = with(|v| v["documents"][0]["uses"][0]["occurrence"] = json!(2));
    assert_eq!(detail(&past), "use occurrence");
    let definition = with(|v| {
        v["documents"][0]["uses"][0]["occurrence"] = json!(0);
        v["documents"][0]["uses"][0]["range"] = json!([0, 3, 7]);
    });
    assert_eq!(detail(&definition), "use of a definition");
    let range = with(|v| v["documents"][0]["uses"][0]["range"] = json!([1, 25, 28]));
    assert_eq!(detail(&range), "use range");
    let repeated = with(|v| {
        let annotation = v["documents"][0]["uses"][0].clone();
        v["documents"][0]["uses"]
            .as_array_mut()
            .unwrap()
            .push(annotation);
        v["documents"][0]["triggers"][0]["uses"] = json!(2);
    });
    assert_eq!(detail(&repeated), "use order");
}

#[test]
fn a_source_use_lies_inside_its_trigger() {
    let value = with(|v| v["documents"][0]["triggers"][0]["range"] = json!([1, 12, 24]));
    assert_eq!(detail(&value), "use outside its trigger");
}

#[test]
fn ranges_must_be_nonempty_and_inside_their_document() {
    let empty = with(|v| v["documents"][0]["triggers"][0]["range"] = json!([1, 20, 20]));
    assert_eq!(detail(&empty), "empty range");
    let past_line = with(|v| v["documents"][0]["triggers"][0]["range"] = json!([1, 20, 99]));
    assert_eq!(detail(&past_line), "range outside its document");
    let past_end = with(|v| v["documents"][0]["triggers"][0]["range"] = json!([1, 20, 9, 0]));
    assert_eq!(detail(&past_end), "range outside its document");
    let negative = with(|v| v["documents"][0]["triggers"][0]["range"] = json!([-1, 20, 30]));
    assert_eq!(detail(&negative), "range components");
}

#[test]
fn a_column_inside_a_scalar_is_invalid() {
    // "é" is two UTF-8 code units: column 1 splits it.
    let text = "é!\n";
    let mut document = scip::types::Document::new();
    document.relative_path = "a.rs".to_owned();
    let mut index = scip::types::Index::new();
    index.documents = vec![document];
    let value = json!({"v": 1, "documents": [{"path": "a.rs", "sha256": sha(text),
        "status": "complete", "uses": [], "generated": [], "members": [],
        "triggers": [{"kind": "fnLike", "range": [0, 1, 3], "macro": null, "annotated": null,
            "expansion": "complete", "descended": 0, "uses": 0, "generated": 0, "members": 0,
            "unresolvedLocal": 0, "unrepresentedCalls": 0}]}]});
    let mut documents = Texts(BTreeMap::from([("a.rs", text)]));
    let result = validate(
        &index.write_to_bytes().unwrap(),
        &serde_json::to_vec(&value).unwrap(),
        Writer::Driver,
        &mut documents,
        &mut budget(),
    );
    assert!(
        matches!(result, Err(Failure::Invalid(detail)) if detail == "range outside its document")
    );
}

#[test]
fn trigger_counts_equal_their_records() {
    let value = with(|v| v["documents"][0]["triggers"][0]["generated"] = json!(2));
    assert_eq!(detail(&value), "trigger counts");
    let index = with(|v| v["documents"][0]["generated"][0]["trigger"] = json!(1));
    assert_eq!(detail(&index), "trigger index");
}

#[test]
fn repeated_records_are_invalid() {
    let generated = with(|v| {
        let record = v["documents"][0]["generated"][0].clone();
        v["documents"][0]["generated"]
            .as_array_mut()
            .unwrap()
            .push(record);
        v["documents"][0]["triggers"][0]["generated"] = json!(2);
    });
    assert_eq!(detail(&generated), "generated order");
    let trigger = with(|v| {
        let trigger = v["documents"][0]["triggers"][0].clone();
        v["documents"][0]["triggers"]
            .as_array_mut()
            .unwrap()
            .push(trigger);
    });
    assert_eq!(detail(&trigger), "trigger order");
}

#[test]
fn a_capped_document_has_no_records() {
    let value = with(|v| v["documents"][0]["status"] = json!("capped:tokens"));
    assert_eq!(detail(&value), "records in a capped document");
    let free = with(|v| v["documents"][1]["status"] = json!("capped:triggers"));
    check(&free, Writer::Driver).unwrap();
    let unknown = with(|v| v["documents"][1]["status"] = json!("capped:other"));
    assert_eq!(detail(&unknown), "document status");
}

#[test]
fn only_trellis_writes_parts_and_bare_entries() {
    // The driver never names a part or writes `none`.
    let bare = with(|v| {
        v["documents"][1] = serde_json::to_value(Entry::bare("src/other.rs", &sha(OTHER))).unwrap()
    });
    assert_eq!(detail(&bare), "entry part");
    let none = with(|v| v["documents"][1]["status"] = json!("none"));
    assert_eq!(detail(&none), "document status");
    // Trellis names one on every entry, and only a bare one is `none`.
    let composed = with(|v| {
        v["documents"][0]["source"] = json!("resident");
        v["documents"][1] = serde_json::to_value(Entry::bare("src/other.rs", &sha(OTHER))).unwrap();
    });
    check(&composed, Writer::Trellis).unwrap();
    let unnamed = with(|v| v["documents"][0]["source"] = json!("resident"));
    assert!(
        matches!(check(&unnamed, Writer::Trellis), Err(Failure::Invalid(d)) if d == "entry part")
    );
    let bare_records = with(|v| {
        v["documents"][0]["source"] = json!("bare");
        v["documents"][0]["status"] = json!("none");
        v["documents"][1]["source"] = json!("cache");
    });
    assert!(
        matches!(check(&bare_records, Writer::Trellis), Err(Failure::Invalid(d)) if d == "records in a capped document")
    );
}

#[test]
fn the_budget_bounds_bytes_rows_and_live_memory_before_decoding() {
    let bytes = serde_json::to_vec(&sidecar()).unwrap();
    let charge = charge_of(&bytes);
    // Six objects: the sidecar, two entries, a trigger, a use and a generated record.
    assert_eq!(charge.rows, 6);
    assert_eq!(charge.bytes, bytes.len() as u64);
    assert!(charge.memory >= 2 * bytes.len() as u64);
    let limited = |change: fn(&mut Budget)| {
        let mut budget = budget();
        change(&mut budget);
        validate(&scip(), &bytes, Writer::Driver, &mut texts(), &mut budget)
    };
    assert!(matches!(
        limited(|b| b.bytes = 10),
        Err(Failure::Limit("extension bytes"))
    ));
    assert!(matches!(
        limited(|b| b.rows = 5),
        Err(Failure::Limit("extension rows"))
    ));
    assert!(matches!(
        limited(|b| b.memory = 100),
        Err(Failure::Limit("extension memory"))
    ));
    // The charge is taken before anything is decoded: bytes that are not even JSON are over
    // the bound, not invalid.
    let mut small = Budget {
        bytes: 1 << 20,
        rows: 1000,
        memory: 64,
    };
    let result = validate(&scip(), b"{{{{", Writer::Driver, &mut texts(), &mut small);
    assert!(matches!(result, Err(Failure::Limit("extension memory"))));
}

/// One budget covers a run's parts together (B2): two parts that each fit alone do not fit
/// together, whether the second is a validated resident part or a cache hit, and a refused
/// part charges nothing.
#[test]
fn parts_that_fit_alone_can_exceed_the_shared_budget() {
    let bytes = serde_json::to_vec(&sidecar()).unwrap();
    let one = charge_of(&bytes);
    let mut shared = Budget {
        bytes: 2 * one.bytes - 1,
        rows: 1000,
        memory: 1 << 30,
    };
    let first = validate_driver(&scip(), bytes.clone(), &mut texts(), &mut shared).unwrap();
    assert_eq!(first.bytes(), &bytes[..]);
    // The validated part keeps its bytes and records charged, and returns its live memory.
    assert_eq!(shared.bytes, one.bytes - 1);
    assert_eq!(shared.rows, 1000 - one.rows);
    assert_eq!(shared.memory, 1 << 30);
    let left = shared;
    // A second resident part of the same size fits a fresh budget, but not what is left.
    validate_driver(&scip(), bytes.clone(), &mut texts(), &mut budget()).unwrap();
    assert!(matches!(
        validate_driver(&scip(), bytes.clone(), &mut texts(), &mut shared),
        Err(Failure::Limit("extension bytes"))
    ));
    assert_eq!(shared, left);
    // So does a cache hit's stored entries, charged before they are decoded.
    assert!(budget().charge(&bytes).is_ok());
    assert!(matches!(
        shared.charge(&bytes),
        Err(Failure::Limit("extension bytes"))
    ));
    assert_eq!(shared, left);
}

/// SCIP ranges and the sidecar's share one position rule (#652): a CRLF line's content ends
/// before its CR, so a range that ends on the CR is outside its document.
#[test]
fn a_range_ending_on_a_crlf_lines_cr_is_outside_its_document() {
    let text = "fn a() {}\r\nfn b() {}\r\n";
    let mut document = scip::types::Document::new();
    document.relative_path = "a.rs".to_owned();
    let mut index = scip::types::Index::new();
    index.documents = vec![document];
    let scip = index.write_to_bytes().unwrap();
    let check = |end: i32| {
        let value = json!({"v": 1, "documents": [{"path": "a.rs", "sha256": sha(text),
            "status": "complete", "uses": [], "generated": [], "members": [],
            "triggers": [{"kind": "fnLike", "range": [0, 0, end], "macro": null,
                "annotated": null, "expansion": "complete", "descended": 0, "uses": 0,
                "generated": 0, "members": 0, "unresolvedLocal": 0,
                "unrepresentedCalls": 0}]}]});
        validate(
            &scip,
            &serde_json::to_vec(&value).unwrap(),
            Writer::Driver,
            &mut Texts(BTreeMap::from([("a.rs", text)])),
            &mut budget(),
        )
    };
    check(9).unwrap();
    assert!(
        matches!(check(10), Err(Failure::Invalid(detail)) if detail == "range outside its document")
    );
}

#[test]
fn an_entry_that_is_not_wanted_is_checked_only_for_its_shape() {
    struct Inherited(Texts);
    impl Documents for Inherited {
        fn hash(&mut self, path: &str) -> anyhow::Result<Option<String>> {
            self.0.hash(path)
        }
        fn text(&mut self, path: &str) -> anyhow::Result<Vec<u8>> {
            self.0.text(path)
        }
        fn wanted(&mut self, path: &str) -> anyhow::Result<bool> {
            Ok(path == "src/other.rs")
        }
    }
    // A replaced document's entry describes the base's text, not this revision's.
    let replaced = with(|v| v["documents"][0]["sha256"] = json!("0".repeat(64)));
    validate(
        &scip(),
        &serde_json::to_vec(&replaced).unwrap(),
        Writer::Driver,
        &mut Inherited(texts()),
        &mut budget(),
    )
    .unwrap();
}

#[test]
fn trellis_encodes_what_it_parses() {
    let parsed = check(&sidecar(), Writer::Driver).unwrap();
    let bytes = encode(parsed.documents.clone());
    assert_eq!(parse(&bytes).unwrap(), parsed);
}
