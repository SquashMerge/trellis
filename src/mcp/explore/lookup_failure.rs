//! Guidance after exhaustive literal resolution found no target.
use super::{BUILT_IN_RULES, KINDS};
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
    let mut candidates = lookup_candidates::candidates(
        literal,
        response,
        Some(Inventories {
            documents,
            configuration: Some(configuration),
        }),
        check,
    )?;
    // #1783: without a kind, a path the index does not hold may be a file about to be written.
    if kind.is_none() && crate::rules::valid_rules_for_path(literal) {
        candidates.truncate(lookup_candidates::SUGGESTIONS - 1);
        candidates.push(json!({"kind":"file","target":literal}));
    }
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
    // #1705: guidance names only Explore targets, the one tool an Explore session lists.
    let message = if literal.strip_prefix("./").unwrap_or(literal) == crate::rules::RULES_PATH {
        "For the rules configuration, explore a rule (kind \"rule\", such as $layers), a layer or an app; each answers its rules section"
    } else if BUILT_IN_RULES.contains(&literal) || configuration.has_rule_name(literal) {
        // Only an explicit other kind misses a rule's name.
        error["alternative"] = json!({"kind":"rule","target":literal});
        "For a rule, pass kind \"rule\""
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
