//! The retargeted `trellis_show` (#1869, #1744 §3.2): #818's operation on an Explore target.
//!
//! It resolves an indexed symbol or file as `trellis_explore` does, and then makes #818's own
//! checks, so an answer has the same outcomes and the same side effect. A target that names
//! nothing, or several things, adds the `candidates` a call can pass back. [`KINDS`] and
//! [`VIEWS`] are separate lists: a new showable kind or view is one more entry in its own.
use super::explore;
use super::lookup_candidates::{self, Inventories, SUGGESTIONS};
use super::readers::ReadCx;
use super::show::{self, Checked};
use super::{EvidenceToolRead, validated_expected_basis, wire};
use anyhow::Context;
use serde_json::{Map, Value, json};

/// The target kinds it shows.
pub(super) const KINDS: [&str; 2] = ["symbol", "file"];
/// The views it takes a viewer to.
pub(super) const VIEWS: [&str; 3] = ["sequence", "class", "source"];

const MISSED: &str =
    "The target names no indexed symbol or file. `candidates` lists any similar ones.";
const MISSED_KIND: &str = "The target names no indexed symbol or file of that `kind`. `candidates` \
     lists any similar ones.";
const AMBIGUOUS: &str = "The target names several indexed symbols or files. Pass the `kind` and \
     `target` of one of `candidates`.";
const AMBIGUOUS_MORE: &str = "The target names several indexed symbols or files. Pass the \
     `kind` and `target` of one of `candidates`, the first five, or a more exact target.";
const SYMBOL_LINE: &str = "The target is a symbol: leave out `line`, and take view `sequence` or \
     `class`.";
const FILE_LINE: &str = "The target is a file: pass `line`, for view `source`.";

pub(super) fn reader<'a>(
    cx: ReadCx<'a>,
    args: &'a Map<String, Value>,
) -> Option<EvidenceToolRead<'a>> {
    let expected = validated_expected_basis(args);
    Some(Box::new(move |runtime, response, _sampled, _query| {
        *cx.show_target.lock().unwrap() = None;
        let mut check = || {
            anyhow::ensure!(
                !cx.cancel.load(std::sync::atomic::Ordering::Acquire)
                    && runtime.mcp_clock_now() < cx.deadline,
                "deadline_exceeded: show read"
            );
            Ok(())
        };
        check()?;
        let pin = response.selected_pin(None)?;
        let target = args["target"].as_str().context("validated target")?;
        let kind = args.get("kind").and_then(Value::as_str);
        let line = args.get("line").and_then(wire::uint);
        let view = view(args);
        let answer =
            |outcome: &str, message: &str| show::envelope(cx.id, pin, view, outcome, message);
        if expected.is_some_and(|expected| expected != pin) {
            return Ok(stale(cx.id, args, pin));
        }
        let documents = response.mcp_native_documents(None, &mut check)?;
        let found = match explore::showable(target, kind, runtime, response, &documents, &mut check)
        {
            Ok(found) => found,
            Err(error) => {
                let mut failure = explore::failed(cx.id, error)?;
                // Explore is what locates the fault in a rules file (#837).
                if let Some(error) = failure["error"].as_object_mut() {
                    error.remove("diagnostic");
                }
                return Ok(failure);
            }
        };
        let [only] = found.as_slice() else {
            let (outcome, message) = match found.len() {
                0 if kind.is_some() => ("not_found", MISSED_KIND),
                0 => ("not_found", MISSED),
                1..=SUGGESTIONS => ("invalid", AMBIGUOUS),
                _ => ("invalid", AMBIGUOUS_MORE),
            };
            let mut envelope = answer(outcome, message);
            envelope["data"]["candidates"] = if found.is_empty() {
                let inventories = Inventories {
                    documents: &documents,
                    configuration: None,
                };
                Value::Array(lookup_candidates::candidates(
                    target,
                    response,
                    inventories,
                    &mut check,
                )?)
            } else {
                found.iter().take(SUGGESTIONS).map(candidate).collect()
            };
            return Ok(envelope);
        };
        let checked = match (only["identity"]["syntaxId"].as_str(), line) {
            (Some(id), None) => show::check_symbol(response, pin, view == "class", id.to_owned())?,
            (Some(_), Some(_)) => Err(("invalid", SYMBOL_LINE)),
            (None, Some(line)) => {
                let path = only["path"].as_str().context("file candidate path")?;
                show::check_source(response, pin, path, line)?
            }
            (None, None) => Err(("invalid", FILE_LINE)),
        };
        check()?;
        Ok(match show::checked_answer(cx.id, pin, view, checked) {
            Checked::Answer(envelope) => envelope,
            Checked::Show(envelope, target, pin) => {
                *cx.show_target.lock().unwrap() = Some((target, pin));
                envelope
            }
        })
    }))
}

/// The view a call asks for. Validation made `line` and it agree.
fn view(args: &Map<String, Value>) -> &str {
    match args.get("view").and_then(Value::as_str) {
        Some(view) => view,
        None if args.contains_key("line") => "source",
        None => "sequence",
    }
}

/// The answer to a call whose `expectedBasis` is not the head `pin`.
pub(super) fn stale(id: &Value, args: &Map<String, Value>, pin: crate::model::IndexPin) -> Value {
    show::envelope(id, pin, view(args), "stale", show::STALE)
}

/// One of several resolved targets as a lookup candidate: the `target` that names only it, and
/// a symbol's stable lookup key as `label` (#1702).
fn candidate(found: &Value) -> Value {
    let Some(id) = found["identity"]["syntaxId"].as_str() else {
        return json!({"kind":"file","target":found["path"]});
    };
    let mut candidate = json!({"kind":"symbol","target":id});
    if found["lookupKey"] != id {
        candidate["label"] = found["lookupKey"].clone();
    }
    candidate
}

/// The catalog entry: #818's answers with `candidates`, and the failures of a read that resolves
/// through the architecture core.
pub fn entry() -> Value {
    let mut defs = super::catalog::definition_closure(
        &super::catalog::definitions(),
        ["Basis", "Failure", "RequestId", "Text", "UInt"],
    );
    super::catalog::add_startup_progress(&mut defs);
    let mut entry = show::entry();
    let mut success = entry["outputSchema"]["oneOf"][0].clone();
    let data = &mut success["properties"]["data"];
    data["properties"]["view"]["enum"] = json!(VIEWS);
    data["properties"]["candidates"] = lookup_candidates::schema(&KINDS);
    data["allOf"]
        .as_array_mut()
        .expect("show outcome conditions")
        .push(json!({"if":{"required":["candidates"]},
            "then":{"properties":{"outcome":{"enum":["not_found","invalid"]}}}}));
    // A `line` is what asks for a file's source, and nothing else takes one.
    entry["inputSchema"] = json!({"type":"object","additionalProperties":false,
        "$defs":{"Basis":defs["Basis"],"UInt":defs["UInt"]},
        "properties":{"schemaVersion":{"const":1},
            "target":{"type":"string","minLength":1},
            "kind":{"enum":KINDS},
            "view":{"enum":VIEWS},
            "line":{"type":"integer","minimum":1,"maximum":crate::metrics_ranked::MAX_UINT},
            "workspace":{"type":"string","maxLength":4096},
            "expectedBasis":{"$ref":"#/$defs/Basis","type":"object"}},
        "required":["schemaVersion","target"],
        "if":{"required":["line"]},
        "then":{"properties":{"kind":{"const":"file"},"view":{"const":"source"}}},
        "else":{"properties":{"kind":{"const":"symbol"},
            "view":{"enum":["sequence","class"]}}}});
    entry["description"] = json!(
        "Show the user an Explore target in open Trellis viewers: a symbol's `sequence` (default) or `class`, or a file's `source` at `line`. Changes only the display."
    );
    entry["outputSchema"] = json!({"type":"object","$defs":defs,
        "oneOf":[success,{"$ref":"#/$defs/Failure"}]});
    entry
}
