//! `trellis_show` (#818): take the user's open viewers of this checkout to one Sequence, Class
//! diagram or source line.
//!
//! The target is checked inside the call's admitted snapshot the way the browser's own deep
//! links check theirs (#787): the stale pin, then existence, then the view's own bounds. Only a
//! target that passes is recorded, after the read is finished, as the checkout's one latest view
//! request ([`crate::daemon::view_request`]). The answer is always one typed outcome.
use crate::daemon::registry::CheckoutEvidence;
use crate::daemon::view_request::{Shown, ViewTarget};
use crate::model::{IndexPin, SymbolKind};
use crate::store::mcp_read::SourceRangeRejected;
use serde_json::{Value, json};

pub const NAME: &str = "trellis_show";

/// The answer both schemas describe; [`super::show_target::entry`] completes the entry.
const ENTRY: &str = include_str!("show_entry.json");

pub fn entry() -> Value {
    serde_json::from_str(ENTRY).expect("static trellis_show entry must parse")
}

/// One outcome's envelope at the admitted basis. Messages are static server text.
pub(super) fn envelope(
    id: &Value,
    pin: IndexPin,
    view: &str,
    outcome: &str,
    message: &str,
) -> Value {
    json!({"schemaVersion":1,"requestId":id,
        "evidenceBasis":{"indexGeneration":pin.index_generation.to_string(),"indexRevision":pin.index_revision},
        "data":{"outcome":outcome,"view":view,"generation":null,"message":message},
        "warnings":[],"partial":false,"truncated":false,"truncationReason":null})
}

/// The first check's refusal, in both contracts.
pub(super) const STALE: &str = "expectedBasis is not the current index snapshot. Read the target \
     again at the evidenceBasis of this answer.";

/// What the read decided: an answer, or a target to record once the read has finished.
pub enum Checked {
    Answer(Value),
    Show(Value, ViewTarget, IndexPin),
}

/// Why a target cannot be shown: the outcome, and its static message.
pub(super) type Refusal = (&'static str, &'static str);

/// The answer for one checked target: recorded once the read has finished, or refused.
pub(super) fn checked_answer(
    id: &Value,
    pin: IndexPin,
    view: &str,
    checked: Result<ViewTarget, Refusal>,
) -> Checked {
    match checked {
        Ok(target) => Checked::Show(
            envelope(id, pin, view, "recorded", "Recorded."),
            target,
            pin,
        ),
        Err((outcome, message)) => Checked::Answer(envelope(id, pin, view, outcome, message)),
    }
}

/// One line of an indexed file, read as the browser's source view reads it.
pub(super) fn check_source(
    response: &CheckoutEvidence,
    pin: IndexPin,
    path: &str,
    line: u64,
) -> anyhow::Result<Result<ViewTarget, Refusal>> {
    let message = match response.mcp_source(path, line, line, Some(pin), None) {
        Ok(Some(_)) => {
            return Ok(Ok(ViewTarget::Source {
                path: path.to_owned(),
                line,
            }));
        }
        Ok(None) => return Ok(Err(("not_found", "No indexed file at that path."))),
        // Every typed reason the cached line cannot be read is a target that
        // cannot be shown (#818), never a failure.
        Err(error) => match error.downcast_ref::<SourceRangeRejected>() {
            Some(SourceRangeRejected::LineAbsent) => {
                "The line is past the end of the indexed file."
            }
            Some(SourceRangeRejected::ByteCap | SourceRangeRejected::LineCap) => {
                "The line is longer than 16 KiB, so it cannot be shown."
            }
            Some(SourceRangeRejected::NotUtf8) => "The indexed line is not UTF-8 text.",
            None => return Err(error),
        },
    };
    Ok(Err(("invalid", message)))
}

/// One declaration's Sequence or Class diagram, admitted by the browser's own read of it.
pub(super) fn check_symbol(
    response: &CheckoutEvidence,
    pin: IndexPin,
    class: bool,
    symbol_id: String,
) -> anyhow::Result<Result<ViewTarget, Refusal>> {
    let Some((_, symbol)) = response.symbol_at(&symbol_id, Some(pin))? else {
        return Ok(Err((
            "not_found",
            "No indexed declaration has that symbol ID.",
        )));
    };
    if class {
        let request = crate::class_diagram::ClassDiagramRequest {
            seed: symbol_id.clone(),
            expected_revision: pin,
            expanded: vec![],
            include_unmatched: false,
            include_hierarchy: false,
        };
        if let Err(error) = response.class_diagram_at(&request) {
            return match error.downcast_ref::<crate::class_diagram::InvalidRequest>() {
                Some(crate::class_diagram::InvalidRequest(message)) => {
                    Ok(Err(("invalid", *message)))
                }
                None => Err(error),
            };
        }
        return Ok(Ok(ViewTarget::Class { symbol_id }));
    }
    if !matches!(symbol.kind, SymbolKind::Function | SymbolKind::Method) {
        return Ok(Err((
            "invalid",
            "A sequence starts at a function or method.",
        )));
    }
    // The deep link's own read: the sequence must be admitted for this exact seed.
    Ok(match response.sequence_at(&symbol_id, pin, false)? {
        Some(sequence) if sequence.seed.id == symbol_id => Ok(ViewTarget::Sequence { symbol_id }),
        _ => Err(("not_found", "No indexed sequence for that symbol ID.")),
    })
}

/// A checked target waiting for its call's final successful send decision.
pub struct Pending {
    pub runtime: Option<std::sync::Arc<crate::daemon::registry::CheckoutRuntime>>,
    pub target: ViewTarget,
    pub pin: IndexPin,
}

/// Records `pending` at its call's send decision and completes the tool result answered with
/// it. Without a runtime or an open viewer, the answer is `no_viewer` and nothing is recorded.
pub fn commit(pending: Pending, result: Value, name: &str, modern: bool) -> Value {
    let shown = pending.runtime.map_or(Shown::NoViewer, |runtime| {
        runtime
            .view_requests()
            .show(pending.target, pending.pin, std::time::Instant::now())
    });
    super::tools::result(
        name,
        record(result["structuredContent"].clone(), shown),
        modern,
    )
}

/// Completes a checked target's answer with what recording it did.
pub fn record(mut envelope: Value, shown: Shown) -> Value {
    let data = &mut envelope["data"];
    match shown {
        Shown::Shown(generation) => {
            data["generation"] = json!(generation);
            data["message"] = json!(
                "Recorded for the open viewers of this checkout. A viewer follows it unless it is \
                 pinned; one at another index snapshot shows a note instead."
            );
        }
        Shown::NoViewer => {
            data["outcome"] = json!("no_viewer");
            data["message"] =
                json!("No browser tab or Herdr pane has this checkout open, so nothing was shown.");
        }
    }
    envelope
}

/// The bounded display summary.
pub fn summary(envelope: &Value) -> String {
    format!(
        "{NAME}: {} {}; full result in structuredContent.",
        envelope["data"]["outcome"].as_str().expect("show outcome"),
        envelope["data"]["view"].as_str().expect("show view"),
    )
}
