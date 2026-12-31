//! `trellis_search`'s answer (#1744): compact rows whose `target` Explore takes, fitted to
//! the longest prefix within the response frame.
use super::*;
use crate::mcp::search::SearchIndexStatus;
use crate::mcp::target_search::NAME;
use crate::store::mcp_read::{McpCode, McpFindWithLines};
use crate::store::unmeasured::Unmeasured;

/// The row fields a value shared by at least two rows is written once for, in `defaults`.
const HOISTED: [&str; 2] = ["symbolKind", "role"];

/// #1935: the note of an answer without exact matches. A list of declarations was read as one of call sites. `kind`
/// keeps the call from waiting for the architecture, as a target of any kind can.
const NOTE: &str = "Declarations only. For callers, pass `target` to trellis_explore with `kind:\"symbol\"`, `aspects:[\"callers\"]`.";
/// #2103: the note of an answer that lists only exact matches.
const EXACT_NOTE: &str = "Only exact matches. For similar code, use `match:\"meaning\"`. For callers, pass `target` to trellis_explore with `kind:\"symbol\"`, `aspects:[\"callers\"]`.";

/// One page before fitting: its rows in order.
pub struct Page<'a> {
    pub mode: &'static str,
    /// `has_more` when known or possible matches are left out of the rows.
    pub found: McpFindWithLines,
    /// For each row, whether its lookup key names it alone, so that the key is its target.
    pub keyed: Vec<bool>,
    pub evidence: Evidence<'a>,
}

/// What an answer says about the matches it does not list.
pub enum Evidence<'a> {
    /// `name`: the documents whose unmeasured source could hold another match (#1674).
    Name(&'a Unmeasured),
    /// `auto` with exact matches: every row is one.
    Exact(ExactRows),
    /// `meaning`, and `auto` without an exact match.
    Ranked(RankedRows),
}

/// Rows that a ranking found.
pub struct RankedRows {
    pub index: SearchIndexStatus,
    /// What matched each row.
    pub matched_by: Vec<Vec<&'static str>>,
    /// The `exactName` status when an `auto` query was one name: `none`, or `unknown` after a
    /// stopped app scan.
    pub exact_name: Option<&'static str>,
}

/// Rows with exactly the asked name.
pub struct ExactRows {
    pub more: bool,
    pub stopped: bool,
    /// Each row's first lines of code; empty when the page has too many rows for them.
    pub code: Vec<McpCode>,
}

impl ExactRows {
    /// The coverage of the exact matches; `clipped` when some rows didn't fit.
    fn status(&self, clipped: bool) -> &'static str {
        if self.stopped {
            "unknown"
        } else if self.more || clipped {
            "more"
        } else {
            "all"
        }
    }
}

/// The path and the name that a lookup key as a target spells.
fn spelled(key: &str) -> Option<(&str, &str)> {
    Some((key.split_once("::")?.0, key.rsplit_once("::")?.1))
}

fn completeness(unmeasured: &Unmeasured, truncated: bool) -> Value {
    let documents = unmeasured.documents;
    let complete = !truncated && documents == 0;
    let mut clauses = Vec::new();
    if truncated {
        clauses.push("more matches may exist: raise limit (at most 50) or narrow the query".into());
    }
    if documents > 0 {
        clauses.push(format!(
            "unmeasured source in {documents} {} could hold another match",
            if documents == 1 {
                "document"
            } else {
                "documents"
            }
        ));
    }
    if complete {
        clauses.push("every measured declaration that matches is listed".into());
    }
    json!({
        "status":if complete { "complete" } else { "partial" },
        "truncated":truncated,
        "gapDocuments":documents,
        "gaps":unmeasured.samples.iter().take(3)
            .map(|place| json!({"path":place.path,"line":place.line}))
            .collect::<Vec<_>>(),
        "limits":["procMacros"],
        "note":clauses.join("; "),
    })
}

/// The page's longest prefix of rows that fits the frame, or `None` when not even an empty
/// one does.
pub fn page(
    id: &Value,
    page: &Page<'_>,
    tiers: &Tiers,
    root: &std::path::Path,
    catching_up: bool,
    modern: bool,
) -> Result<Option<Value>, &'static str> {
    let rows = &page.found.symbols;
    let complete = page.keyed.len() == rows.len()
        && match &page.evidence {
            Evidence::Name(_) => true,
            Evidence::Exact(exact) => exact.code.is_empty() || exact.code.len() == rows.len(),
            Evidence::Ranked(ranked) => {
                ranked.matched_by.len() == rows.len()
                    && !ranked.matched_by.iter().any(Vec::is_empty)
            }
        };
    if !complete {
        return Err("store_unavailable: invalid search match membership");
    }
    for emitted in (0..=rows.len()).rev() {
        let envelope = envelope(id, page, emitted, tiers, root, catching_up)?;
        if line_bytes_of(NAME, id, &envelope, modern) <= crate::mcp::wire::RESPONSE_BYTES {
            return Ok(Some(envelope));
        }
    }
    Ok(None)
}

fn envelope(
    id: &Value,
    page: &Page<'_>,
    emitted: usize,
    tiers: &Tiers,
    root: &std::path::Path,
    catching_up: bool,
) -> Result<Value, &'static str> {
    let found = &page.found;
    let mut hits: Vec<serde_json::Map<String, Value>> = found.symbols[..emitted]
        .iter()
        .zip(&page.keyed)
        .enumerate()
        .map(|(index, (symbol, keyed))| {
            let declaration = &symbol.symbol.declaration;
            let mut hit = serde_json::Map::new();
            let key = symbol.source.stable_lookup_key.as_deref();
            let target = key.filter(|_| *keyed);
            hit.insert(
                "target".into(),
                json!(target.unwrap_or(&declaration.syntax_id)),
            );
            // A declaration without a stable key (#1708) has no label.
            if let (None, Some(label)) = (target, key) {
                hit.insert("label".into(), json!(label));
            }
            // A key says its path and name itself, unless one of them contains `::`.
            let (path, name) = target.and_then(spelled).unzip();
            if path != Some(declaration.document.path.as_str()) {
                hit.insert("path".into(), json!(declaration.document.path));
            }
            if name.is_none() || name != declaration.name.as_deref() {
                hit.insert("name".into(), json!(declaration.name));
            }
            hit.insert("symbolKind".into(), json!(declaration.kind));
            hit.insert("role".into(), json!(declaration.role));
            let lines = symbol.source.lines;
            hit.insert("line".into(), json!(lines.map(|lines| lines.start)));
            match &page.evidence {
                Evidence::Name(_) => {}
                Evidence::Exact(exact) => {
                    if let Some(code) = exact.code.get(index) {
                        if let Some(lines) = lines {
                            hit.insert("endLine".into(), json!(lines.end));
                        }
                        if let Some(text) = &code.text {
                            hit.insert("code".into(), json!(text));
                        }
                        if code.cut {
                            hit.insert("codeCut".into(), json!(true));
                        }
                    }
                }
                Evidence::Ranked(ranked) => {
                    hit.insert("matchedBy".into(), json!(ranked.matched_by[index]));
                }
            }
            hit
        })
        .collect();
    let mut defaults = serde_json::Map::new();
    hoist_defaults(hits.iter_mut().collect(), &HOISTED, &mut defaults);

    let clipped = emitted < found.symbols.len();
    let truncated = clipped || found.has_more;
    let note = match &page.evidence {
        Evidence::Exact(_) => EXACT_NOTE,
        Evidence::Name(_) | Evidence::Ranked(_) => NOTE,
    };
    let mut data = json!({"match":page.mode,"note":note,"hits":hits});
    let (coverage, partial) = match &page.evidence {
        Evidence::Name(unmeasured) => {
            let completeness = completeness(unmeasured, truncated);
            let partial = completeness["status"] != "complete";
            data["completeness"] = completeness;
            (
                completeness::unmeasured_warning(unmeasured, "a declaration matching the query"),
                partial,
            )
        }
        evidence => {
            let exact_name = match evidence {
                Evidence::Ranked(ranked) => {
                    // How far the answer's retrieval reached; status and describe name the model.
                    let index = &ranked.index;
                    data["searchIndex"] = json!({"state":index.state,
                        "declarations":index.declarations,"embedded":index.embedded,
                        "lexical":index.lexical,"unavailableReason":index.unavailable_reason()});
                    ranked.exact_name
                }
                Evidence::Exact(exact) => Some(exact.status(clipped)),
                Evidence::Name(_) => None,
            };
            if let Some(status) = exact_name {
                data["exactName"] = json!({"status":status});
            }
            let syntax = scope_incomplete(&found.scope);
            let warning = coverage_incomplete(&syntax, &[]);
            let partial = truncated || warning.is_some();
            (warning, partial)
        }
    };
    if !defaults.is_empty() {
        data["defaults"] = Value::Object(defaults);
    }
    // #528: the listed rows' languages, or with none the searched ones.
    let languages: Vec<&str> = if emitted == 0 {
        LANGUAGES
            .into_iter()
            .zip(&found.scope)
            .filter(|(_, row)| row[0] != 0)
            .map(|(language, _)| language)
            .collect()
    } else {
        found.symbols[..emitted]
            .iter()
            .map(|symbol| symbol.symbol.declaration.document.language.as_str())
            .collect()
    };
    let warnings: Vec<Value> = coverage
        .into_iter()
        .chain(syntax_only(tiers, languages))
        .collect();
    let reason = if clipped {
        Some("response_bytes")
    } else {
        found.has_more.then_some("limit")
    };
    Ok(
        json!({"schemaVersion":1,"requestId":id,"workspace":root,"catchingUp":catching_up,
        "evidenceBasis":{"indexGeneration":found.pin.index_generation.to_string(),
            "indexRevision":found.pin.index_revision},
        "data":data,"warnings":warnings,"partial":partial,"truncated":truncated,
        "truncationReason":reason}),
    )
}

#[cfg(test)]
mod tests;
