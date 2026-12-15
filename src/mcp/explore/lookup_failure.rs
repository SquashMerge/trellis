//! Guidance after exhaustive literal resolution found no target.
use super::KINDS;
use crate::architecture_read::ArchitectureConfiguration;
use crate::daemon::registry::CheckoutEvidence;
use crate::mcp::lookup_candidates::{self, Inventories};
use crate::mcp::{catalog, tools};
use crate::native_records::DocumentKey;
use anyhow::Result;
use serde_json::{Value, json};

pub(super) fn answer(
    id: &Value,
    literal: &str,
    kind: Option<&str>,
    response: &CheckoutEvidence,
    documents: &[DocumentKey],
    configuration: &ArchitectureConfiguration,
    check: &mut dyn FnMut() -> Result<()>,
) -> Result<Value> {
    if let Some(answer) = unsupported(id, literal, documents, configuration) {
        return Ok(answer);
    }
    let candidates = lookup_candidates::candidates(
        literal,
        response,
        Some(Inventories {
            documents,
            configuration,
        }),
        check,
    )?;
    let mut result = tools::failure(id, "not_found");
    let error = &mut result["error"];
    error["acceptedKinds"] = json!(KINDS);
    if let Some(kind) = kind {
        error["attemptedKind"] = json!(kind);
    }
    error["candidates"] = Value::Array(candidates);
    Ok(result)
}

fn unsupported(
    id: &Value,
    literal: &str,
    documents: &[DocumentKey],
    configuration: &ArchitectureConfiguration,
) -> Option<Value> {
    let mut result = tools::failure(id, "unsupported_target");
    let error = &mut result["error"];
    let directory = literal.trim_end_matches('/');
    let message = if literal.strip_prefix("./").unwrap_or(literal) == crate::rules::RULES_PATH {
        error["tool"] = json!("trellis_rules_check");
        "For the rules configuration, use trellis_rules_check in a default or all tool session"
    } else if matches!(
        literal,
        "$layers" | "$external" | "$non_production" | "$unassigned" | crate::rules::DECLARATIONS
    ) || configuration.has_rule_name(literal)
    {
        error["tool"] = json!("trellis_rules_explain");
        "For a rule instance, use trellis_rules_explain with the rule and instance target in a default or all tool session; trellis_rules_check lists instances"
    } else if catalog::known(literal) {
        "This is an MCP tool name; call it by name in a session that lists it"
    } else if directory != literal
        && !directory.is_empty()
        && documents
            .iter()
            .any(|document| super::read::in_directory(&document.path, directory))
    {
        error["alternative"] = json!({"kind":"directory","target":directory});
        "For an indexed directory, pass its path without the trailing slash"
    } else {
        return None;
    };
    error["message"] = json!(message);
    Some(result)
}
