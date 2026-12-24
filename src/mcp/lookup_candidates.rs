//! Labelled guidance after an exact lookup found no target (#1639, #1671, #1702). Shared by
//! `trellis_explore` and the classic lookup-key tools. Candidates never resolve the miss.
use crate::architecture_read::ArchitectureConfiguration;
use crate::daemon::registry::CheckoutEvidence;
use crate::mcp::explore::BUILT_IN_RULES;
use crate::mcp::tools;
use crate::native_records::DocumentKey;
use anyhow::Result;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

/// At most this many candidates.
pub(crate) const SUGGESTIONS: usize = 5;

/// The closed schema of a failure's `error.candidates` whose kinds are `kinds`.
pub(crate) fn schema(kinds: &[&str]) -> Value {
    json!({"type":"array","maxItems":SUGGESTIONS,"items":{"type":"object",
        "additionalProperties":false,"properties":{"kind":{"enum":kinds},
            "target":{"type":"string","minLength":1},"label":{"type":"string","minLength":1}},
        "required":["kind","target"]}})
}

/// What a miss may suggest besides symbols: Explore's file, layer and rule inventories. A classic
/// tool takes only symbols, and `trellis_show` symbols and files.
pub(crate) struct Inventories<'a> {
    pub documents: &'a [DocumentKey],
    /// The layers' and rules' source, when the caller takes those.
    pub configuration: Option<&'a ArchitectureConfiguration>,
}

/// The candidates for a missed `literal`, in order: the one type member a file-qualified
/// key missing only its type names (#1702), at any length, then #1639's ranked suggestions
/// (none for a literal over [`tools::FIND_QUERY_BYTES`]), at most
/// [`SUGGESTIONS`] distinct targets in all. Each symbol candidate carries its stable lookup
/// key as `label` when it has one.
pub(crate) fn candidates(
    literal: &str,
    response: &CheckoutEvidence,
    inventories: Option<Inventories<'_>>,
    check: &mut dyn FnMut() -> Result<()>,
) -> Result<Vec<Value>> {
    let mut candidates = Vec::new();
    // The member lookup is exact and bounded by document path and name, so it runs at any
    // admissible length; only #1639's similarity ranking stops at the cutoff below.
    let member = response.mcp_type_member_candidate(literal, check)?;
    if let Some((id, key)) = &member {
        candidates.push(json!({"kind":"symbol","target":id,"label":key}));
    }
    // Longer literals still resolve exactly; only similarity work is skipped.
    if literal.len() > tools::FIND_QUERY_BYTES {
        return Ok(candidates);
    }
    let (ranked, versions) = suggestions(literal, response, inventories, check)?;
    let ranked: Vec<_> = ranked
        .into_iter()
        .filter(|(kind, target)| {
            !(*kind == "symbol" && member.as_ref().is_some_and(|(id, _)| id == target))
        })
        .take(SUGGESTIONS - candidates.len())
        .collect();
    let hits: Vec<(&str, &str)> = ranked
        .iter()
        .filter(|(kind, _)| *kind == "symbol")
        .map(|(_, id)| (versions[id.as_str()].as_str(), id.as_str()))
        .collect();
    let labels = response.mcp_suggestion_lookup_keys(&hits, check)?;
    for (kind, target) in ranked {
        let mut candidate = json!({"kind":kind,"target":target});
        if let Some(label) = labels.get(&target) {
            candidate["label"] = json!(label);
        }
        candidates.push(candidate);
    }
    Ok(candidates)
}

/// #1639's ranked `(kind, target)` suggestions, and each suggested symbol's document version.
type Ranked = (Vec<(&'static str, String)>, BTreeMap<String, String>);

fn suggestions(
    literal: &str,
    response: &CheckoutEvidence,
    inventories: Option<Inventories<'_>>,
    check: &mut dyn FnMut() -> Result<()>,
) -> Result<Ranked> {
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
    let mut versions = BTreeMap::new();
    for (name, id, version) in &symbols {
        consider("symbol", &leaf, leaf_bounds, name, id.as_str())?;
        versions
            .entry(id.clone())
            .or_insert_with(|| version.clone());
    }
    if let Some(Inventories {
        documents,
        configuration,
    }) = inventories
    {
        for document in documents {
            let path = document.path.as_str();
            let name = if qualified_path {
                path
            } else {
                path.rsplit('/').next().unwrap_or(path)
            };
            consider("file", &folded_path, path_bounds, name, path)?;
        }
        if let Some(configuration) = configuration {
            for name in configuration.layer_names() {
                consider("layer", &leaf, leaf_bounds, name, name)?;
            }
            // #1705: a rule name is compared whole, as a layer's is.
            let rule = literal.to_ascii_lowercase();
            let rule_bounds = bounds(&rule);
            for name in BUILT_IN_RULES.into_iter().chain(configuration.rule_names()) {
                consider("rule", &rule, rule_bounds, name, name)?;
            }
        }
    }
    let ranked = best
        .into_iter()
        .map(|(_, kind, target)| (kind, target.to_owned()))
        .collect();
    Ok((ranked, versions))
}
