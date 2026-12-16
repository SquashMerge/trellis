//! Guidance after exhaustive literal resolution found no target.
use super::{BUILT_IN_RULES, KINDS};
use crate::architecture_read::ArchitectureConfiguration;
use crate::daemon::registry::CheckoutEvidence;
use crate::mcp::{catalog, tools};
use crate::native_records::DocumentKey;
use anyhow::Result;
use serde_json::{Value, json};
use std::collections::BTreeSet;

pub(super) const SUGGESTIONS: usize = 5;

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
    let candidates = suggestions(literal, response, documents, configuration, check)?;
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

fn suggestions(
    literal: &str,
    response: &CheckoutEvidence,
    documents: &[DocumentKey],
    configuration: &ArchitectureConfiguration,
    check: &mut dyn FnMut() -> Result<()>,
) -> Result<Vec<Value>> {
    // Longer literals still resolve exactly; only similarity work is skipped.
    if literal.len() > tools::FIND_QUERY_BYTES {
        return Ok(Vec::new());
    }
    let leaf = literal.rsplit("::").next().unwrap_or(literal);
    // Only probe strings the existing trigram index can represent. A typo can
    // break a full-name lookup while leaving one end of the name intact.
    let symbols = if let Some((last_start, _)) = leaf.char_indices().rev().nth(2)
        && !leaf.contains('\0')
    {
        let first_end = leaf.char_indices().nth(3).map_or(leaf.len(), |(at, _)| at);
        let mut probes = BTreeSet::from([leaf, &leaf[..first_end], &leaf[last_start..]]);
        // Also sample at the start of each half's interior so a common prefix
        // cannot crowd out a name whose final trigram contains the typo.
        let middle = leaf.chars().count() / 2;
        for start in [middle.saturating_sub(3), middle] {
            let at = |index| {
                leaf.char_indices()
                    .nth(index)
                    .map_or(leaf.len(), |(at, _)| at)
            };
            let probe = &leaf[at(start)..at(start + 3)];
            if probe.chars().count() == 3 {
                probes.insert(probe);
            }
        }
        response.mcp_indexed_symbol_names(
            &probes.into_iter().collect::<Vec<_>>(),
            tools::FIND_QUERY_BYTES,
            check,
        )?
    } else {
        Vec::new()
    };

    let leaf = leaf.to_ascii_lowercase();
    let folded_path = literal.to_ascii_lowercase();
    let qualified_path = literal.contains('/');
    let mut best = BTreeSet::new();
    let bounds = |needle: &str| {
        let len = needle.chars().count();
        (len, (len / 3).clamp(1, 3))
    };
    let leaf_bounds = bounds(&leaf);
    let path_bounds = bounds(&folded_path);
    let mut consider =
        |kind, needle: &str, (len, max_edits): (usize, usize), name: &str, target| -> Result<()> {
            check()?;
            // Apply the same window to the exact selector, so even a short basename
            // cannot produce a full path that exceeds the wire bounds when encoded.
            if len != 0
                && str::len(target) <= tools::FIND_QUERY_BYTES
                && name.len() <= tools::FIND_QUERY_BYTES
                && len.abs_diff(name.chars().count()) <= max_edits
            {
                let distance = strsim::osa_distance(needle, &name.to_ascii_lowercase());
                if distance <= max_edits {
                    best.insert((distance, kind, target));
                    if best.len() > SUGGESTIONS {
                        best.pop_last();
                    }
                }
            }
            Ok(())
        };
    for (name, id) in &symbols {
        consider("symbol", &leaf, leaf_bounds, name, id.as_str())?;
    }
    for document in documents {
        let path = document.path.as_str();
        let name = if qualified_path {
            path
        } else {
            path.rsplit('/').next().unwrap_or(path)
        };
        consider("file", &folded_path, path_bounds, name, path)?;
    }
    for name in configuration.layer_names() {
        consider("layer", &leaf, leaf_bounds, name, name)?;
    }
    // #1705: a rule name is compared whole, as a layer's is.
    let rule = literal.to_ascii_lowercase();
    let rule_bounds = bounds(&rule);
    for name in BUILT_IN_RULES.into_iter().chain(configuration.rule_names()) {
        consider("rule", &rule, rule_bounds, name, name)?;
    }
    Ok(best
        .into_iter()
        .map(|(_, kind, target)| json!({"kind":kind,"target":target}))
        .collect())
}
