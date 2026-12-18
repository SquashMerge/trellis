//! Parity with the reference packet builder on the private slice 0 packet.
//!
//! The packet holds private source and never enters Git, so this test reads it from
//! `TRELLIS_DECIDER_PARITY_DIR` and passes without checking anything when the variable is
//! unset, as in CI. `TRELLIS_DECIDER_PARITY_DERIVED` optionally names a private directory
//! of reference outputs made from the packet: `syntax_fallback_requests.jsonl` (the
//! requests behind the syntax-fallback ablation, from the reference `method_evidence.infer`
//! and `compiler_layer.attach`) and `method_text.jsonl` with the pinned source files it
//! names. The report gives counts only.
//!
//! A configured packet must not pass vacuously: when the variable is set, empty goals,
//! requests, token traces or method-text rows fail the test, and so does any required
//! comparison that counted nothing.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use serde_json::Value;

use super::{Effect, Facts, Language, Packet, method_text};

fn lines(path: &Path) -> Vec<String> {
    std::fs::read_to_string(path)
        .unwrap_or_else(|e| panic!("read {}: {e}", path.display()))
        .lines()
        .map(str::to_owned)
        .collect()
}

fn parse(line: &str) -> Value {
    serde_json::from_str(line).expect("packet JSON")
}

fn index(id: &Value) -> usize {
    id.as_str().expect("block id")[1..]
        .parse::<usize>()
        .expect("block number")
        - 1
}

fn ids(list: &Value) -> Vec<usize> {
    list.as_array().expect("list").iter().map(index).collect()
}

fn facts_of(nodes: &Value) -> Vec<Facts> {
    nodes
        .as_array()
        .expect("nodes")
        .iter()
        .map(|n| Facts {
            depends_on: ids(&n["depends_on"]),
            controls: ids(&n["controls"]),
            predecessors: ids(&n["predecessors"]),
            targets: n["targets"]
                .as_array()
                .expect("targets")
                .iter()
                .map(|t| t.as_str().expect("target").to_owned())
                .collect(),
            effects: n["effects"]
                .as_array()
                .expect("effects")
                .iter()
                .map(|e| Effect::from_name(e.as_str().expect("effect")).expect("known effect"))
                .collect(),
            unresolved: u32::try_from(n["unresolved"].as_u64().expect("count")).expect("small"),
            exits: n["exits"].as_bool().expect("exits"),
        })
        .collect()
}

/// Matched and total counts per language.
#[derive(Default)]
struct Tally(BTreeMap<&'static str, (usize, usize)>);

impl Tally {
    fn add(&mut self, language: Language, ok: bool) {
        let entry = self.0.entry(language.name()).or_default();
        entry.0 += usize::from(ok);
        entry.1 += 1;
    }

    fn report(&self, name: &str) -> bool {
        let (matched, total) = self
            .0
            .values()
            .fold((0, 0), |(m, t), (a, b)| (m + a, t + b));
        let per: Vec<String> = self
            .0
            .iter()
            .map(|(lang, (m, t))| format!("{lang} {m}/{t}"))
            .collect();
        eprintln!(
            "decider parity {name}: {matched}/{total} ({})",
            per.join(", ")
        );
        total > 0 && matched == total
    }
}

struct Goal {
    index: u64,
    id: String,
    language: Language,
    symbol: String,
    method: String,
    goal: String,
    state: String,
    blocks: Value,
}

fn goals(dir: &Path) -> Vec<Goal> {
    lines(&dir.join("slice0/goals.jsonl"))
        .iter()
        .map(|line| {
            let g = parse(line);
            Goal {
                index: g["index"].as_u64().expect("goal index"),
                id: g["id"].as_str().expect("goal id").to_owned(),
                language: Language::from_name(g["source"]["language"].as_str().unwrap())
                    .expect("decider language"),
                symbol: g["source"]["symbol"].as_str().unwrap().to_owned(),
                method: g["method"].as_str().unwrap().to_owned(),
                goal: g["goal"].as_str().unwrap().to_owned(),
                state: g["state_sha256"].as_str().unwrap().to_owned(),
                blocks: g["blocks"].clone(),
            }
        })
        .collect()
}

/// Fails with a clear message when a configured packet file holds no rows.
fn nonempty<T>(rows: Vec<T>, path: &str) -> Vec<T> {
    assert!(
        !rows.is_empty(),
        "decider parity: {path} in the configured packet is empty, so nothing would be compared"
    );
    rows
}

#[test]
fn packet_builder_matches_the_reference_on_the_private_slice() {
    let Some(dir) = std::env::var_os("TRELLIS_DECIDER_PARITY_DIR").map(PathBuf::from) else {
        eprintln!("TRELLIS_DECIDER_PARITY_DIR unset: decider parity skipped");
        return;
    };
    let derived = std::env::var_os("TRELLIS_DECIDER_PARITY_DERIVED").map(PathBuf::from);
    check_packet(&dir, derived.as_deref());
}

/// An empty packet, as a configured `TRELLIS_DECIDER_PARITY_DIR` might hold, must fail
/// rather than pass on 0/0 counts. It needs no private data.
#[test]
#[should_panic(expected = "slice0/goals.jsonl in the configured packet is empty")]
fn an_empty_configured_packet_fails() {
    let dir = tempfile::tempdir().expect("temp dir");
    for file in [
        "slice0/goals.jsonl",
        "slice0/requests.jsonl",
        "vectors/tokens.jsonl",
    ] {
        let path = dir.path().join(file);
        std::fs::create_dir_all(path.parent().unwrap()).expect("packet dir");
        std::fs::write(path, "").expect("empty file");
    }
    check_packet(dir.path(), None);
}

fn check_packet(dir: &Path, derived: Option<&Path>) {
    let goals = nonempty(goals(dir), "slice0/goals.jsonl");
    let requests = nonempty(
        lines(&dir.join("slice0/requests.jsonl")),
        "slice0/requests.jsonl",
    );
    let traces = nonempty(
        lines(&dir.join("vectors/tokens.jsonl")),
        "vectors/tokens.jsonl",
    );
    assert_eq!(goals.len(), requests.len(), "one request per goal");
    let mut packets: HashMap<String, Packet> = HashMap::new();
    let (mut blocks, mut syntax, mut controls, mut exits) = (
        Tally::default(),
        Tally::default(),
        Tally::default(),
        Tally::default(),
    );
    let mut failures = 0;
    for (g, line) in goals.iter().zip(&requests) {
        if packets.contains_key(&g.state) {
            continue;
        }
        let packet = match Packet::build(g.language, &g.symbol, &g.method) {
            Ok(packet) => packet,
            Err(error) => {
                eprintln!(
                    "decider parity: a {} method failed: {error}",
                    g.language.name()
                );
                failures += 1;
                blocks.add(g.language, false);
                continue;
            }
        };
        // (a) Blocks, IDs, lines and parents.
        let built: Vec<Value> = packet
            .blocks()
            .iter()
            .enumerate()
            .map(|(i, b)| {
                serde_json::json!({
                    "id": super::block_id(i),
                    "start": b.start,
                    "end": b.end,
                    "parent": b.parent.map(super::block_id),
                })
            })
            .collect();
        blocks.add(g.language, Value::Array(built) == g.blocks);
        // The syntax evidence and the structural facts against the original packet.
        let original = parse(line);
        let nodes = &original["evidence"]["nodes"];
        let request = packet
            .request(&g.goal, packet.syntax_fallback())
            .expect("request");
        let ours = parse(&request.to_json());
        let same_syntax = ours["evidence"]["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .zip(nodes.as_array().unwrap())
            .all(|(a, b)| {
                [
                    "id",
                    "start",
                    "end",
                    "parent",
                    "kind",
                    "syntax",
                    "role",
                    "parent_kind",
                    "header",
                    "branches",
                    "errors",
                ]
                .iter()
                .all(|k| a[k] == b[k])
            });
        syntax.add(g.language, same_syntax);
        let reference = facts_of(nodes);
        for (ours, theirs) in packet.syntax_facts().iter().zip(&reference) {
            controls.add(g.language, ours.controls == theirs.controls);
            exits.add(g.language, ours.exits == theirs.exits);
        }
        packets.insert(g.state.clone(), packet);
    }
    let mut ok = blocks.report("(a) blocks, IDs, lines and parents per method");
    ok &= syntax.report("syntax evidence per method");
    controls
        .report("structural controls agreeing with compiler controls, per block (informational)");
    exits.report("structural exits agreeing with compiler exits, per block (informational)");

    // (c) The original compiler facts substituted: the canonical requests, byte for byte.
    let mut canonical = Tally::default();
    let mut rendered = Vec::new();
    for (g, line) in goals.iter().zip(&requests) {
        let Some(packet) = packets.get(&g.state) else {
            canonical.add(g.language, false);
            continue;
        };
        let facts = facts_of(&parse(line)["evidence"]["nodes"]);
        let request = packet.request(&g.goal, facts).expect("request");
        canonical.add(g.language, request.to_json() == *line);
        rendered.push((g, request));
    }
    ok &= canonical.report("(c) requests with the original facts, byte for byte");

    // (b) The syntax-fallback facts: the requests behind the ablation, byte for byte.
    if let Some(derived) = derived {
        let expected = lines(&derived.join("syntax_fallback_requests.jsonl"));
        assert_eq!(expected.len(), goals.len());
        let mut fallback = Tally::default();
        for (g, line) in goals.iter().zip(&expected) {
            let ok = packets.get(&g.state).is_some_and(|packet| {
                let request = packet
                    .request(&g.goal, packet.syntax_fallback())
                    .expect("request");
                request.to_json() == *line
            });
            fallback.add(g.language, ok);
        }
        ok &= fallback.report("(b) syntax-fallback ablation requests (syntax depends_on only, unresolved zero; not Arm B), byte for byte");

        // Method text: the declaration's node span in the pinned source file.
        let manifest = derived.join("method_text.jsonl");
        if manifest.exists() {
            let mut texts = Tally::default();
            for line in nonempty(lines(&manifest), "method_text.jsonl") {
                let row = parse(&line);
                let language = Language::from_name(row["language"].as_str().unwrap()).unwrap();
                let file = std::fs::read_to_string(derived.join(row["source"].as_str().unwrap()))
                    .expect("pinned source");
                let start = usize::try_from(row["start"].as_u64().unwrap()).unwrap();
                let admitted = u64::try_from(file.len()).unwrap();
                let text = method_text(language, &file, start, admitted);
                texts.add(language, text.ok() == row["method"].as_str());
            }
            ok &= texts.report("method text from pinned sources");
        }
    }

    // The prompt's token ids, from the packet's tokenizer, against the release trace.
    let tokenizer =
        tokenizers::Tokenizer::from_file(dir.join("weights/tokenizer.json")).expect("tokenizer");
    assert_eq!(traces.len(), goals.len(), "one token trace per goal");
    assert_eq!(rendered.len(), goals.len(), "one rendered request per goal");
    let mut tokens = Tally::default();
    for ((g, request), trace) in rendered.iter().zip(&traces) {
        let trace = parse(trace);
        // Bind the trace to its goal and its candidates before comparing.
        assert_eq!(trace["index"].as_u64(), Some(g.index), "trace order");
        assert_eq!(trace["id"].as_str(), Some(g.id.as_str()), "trace goal");
        let suffixes = trace["suffixes"].as_object().expect("suffixes");
        let keys: Vec<String> = (0..request.candidates()).map(super::block_id).collect();
        let mut traced: Vec<&String> = suffixes.keys().collect();
        let mut wanted: Vec<&String> = keys.iter().collect();
        traced.sort();
        wanted.sort();
        assert_eq!(traced, wanted, "trace candidates");
        let ids = |value: &Value| -> Vec<u32> {
            value
                .as_array()
                .expect("ids")
                .iter()
                .map(|t| u32::try_from(t.as_u64().unwrap()).unwrap())
                .collect()
        };
        let prompt = request.prompt().expect("prompt");
        let built = prompt
            .tokens(|text| {
                tokenizer
                    .encode(text, false)
                    .map(|encoding| encoding.get_ids().to_vec())
            })
            .expect("tokens");
        let questions: Vec<Vec<u32>> = keys.iter().map(|k| ids(&suffixes[k])).collect();
        let method_tokens = trace["method_tokens"].as_u64().map(|n| n as usize);
        tokens.add(
            g.language,
            built.state == ids(&trace["state"])
                && built.questions == questions
                && built.method_tokens == method_tokens,
        );
    }
    ok &= tokens.report("prompt token ids against the release trace");
    assert_eq!(failures, 0, "methods failed to build");
    assert!(ok, "decider parity mismatches; see the counts above");
}
