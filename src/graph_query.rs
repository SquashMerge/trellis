//! The warnings and the producer evidence of measured calls, shared by the Sequence view and MCP.
use anyhow::Result;
use serde::{Deserialize, Deserializer, Serialize};
use std::collections::BTreeSet;

use crate::call_selection::integrity;
pub use crate::call_selection::{
    DefaultProducers, DocumentFacts, GraphDirection, GraphIntegrity, GraphSource, LANGUAGE_NOTE,
    NO_PRODUCER_NOTE, SemanticDocument, multiple_producers_note,
};
pub(crate) use crate::call_selection::{call_disposition, valid_producer_id};
pub use crate::model::BoundaryReason;

fn nullable<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
    d: D,
) -> std::result::Result<Option<T>, D::Error> {
    Option::deserialize(d)
}

/// Declaration order is the contract enum order and the warning sort order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WarningCode {
    CoverageIncomplete,
    StaleEvidence,
    StaleTarget,
    BindingAmbiguous,
    SyntaxOnly,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Warning {
    pub code: WarningCode,
    pub message: String,
    #[serde(deserialize_with = "nullable")]
    pub provenance_id: Option<String>,
}

/// #1687: the documents whose unmeasured native source could hold a site of a node the graph
/// expanded, and the first such place (`path`, 1-based line). The store probes them (#1674,
/// #1701); the engine only applies them. A graph evaluated without a probe has none.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SiteGaps {
    pub documents: u64,
    pub first: Option<(String, u64)>,
}

impl SiteGaps {
    /// The scoped `coverageIncomplete` warning (warnings-v1, #1687), present only when
    /// unmeasured source could hold `what`.
    pub fn warning(&self, what: &str) -> Option<Warning> {
        let (path, line) = self.first.as_ref()?;
        Some(Warning {
            code: WarningCode::CoverageIncomplete,
            message: unmeasured_message(self.documents, path, *line, what),
            provenance_id: None,
        })
    }
}

/// The message of a scoped `coverageIncomplete` warning (#1674): how many searched documents'
/// unmeasured source could hold `what`, and the first place.
pub fn unmeasured_message(documents: u64, path: &str, line: u64, what: &str) -> String {
    format!(
        "Unmeasured source in {documents} searched {} could hold {what}; first at {path}:{line}",
        if documents == 1 {
            "document"
        } else {
            "documents"
        }
    )
}

/// What a scoped `coverageIncomplete` says a gap could hold, in a Sequence view.
pub const SEQUENCE_GAP: &str = "a call of this view";

/// The producer evidence of a document, or `None` when it carries none by design.
pub(crate) fn semantic<'a>(
    scope: &BTreeSet<String>,
    doc: &'a DocumentFacts,
) -> Result<Option<&'a SemanticDocument>> {
    if !scope.contains(&doc.key.language) {
        return Ok(None);
    }
    match &doc.semantic {
        Some(semantic) => Ok(Some(semantic)),
        None if doc
            .projection
            .as_ref()
            .is_some_and(|projection| projection.semantic_status.is_pending()) =>
        {
            Ok(None)
        }
        None => Err(integrity("missing producer coverage tuple")),
    }
}
