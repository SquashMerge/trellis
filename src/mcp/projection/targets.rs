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
const NOTE: &str = "Declarations only. For callers and other uses, pass `target` to trellis_explore with `kind:\"symbol\"`, `aspects:[\"callers\"]`.";
/// #2103: the note of an answer that lists only exact matches.
const EXACT_NOTE: &str = "Only exact matches. For similar code, use `match:\"meaning\"`. For callers and other uses, pass `target` to trellis_explore with `kind:\"symbol\"`, `aspects:[\"callers\"]`.";

/// #2104: the note of an answer that also lists the first callers. Many clients' models read little
/// else, so it says how much of the list is there and whether calls can be missing.
fn callers_note(callers: &Value) -> Option<String> {
    let shown = callers.get("rows")?.as_array()?.len();
    let page = &callers["page"];
    let total = &page["total"];
    let status = match callers["meta"]["completeness"]["status"].as_str() {
        Some("complete") => {
            "Status of the whole list: `complete`. The list has the measured calls by this name that reach this declaration, in the searched files at this basis. Other calls and uses can be missing.".to_owned()
        }
        status => format!(
            "Status of the whole list: `{}`. Calls and other uses can be missing.",
            status.unwrap_or("gaps")
        ),
    };
    let more = page["nextOffset"].as_u64().map_or_else(String::new, |next| {
        format!(
            " For more in the same checkout, pass `target` to trellis_explore with `kind:\"symbol\"`, `aspects:[\"callers\"]`, `offset:{next}` and this answer's `evidenceBasis` as `expectedBasis`."
        )
    });
    Some(format!(
        "Only exact matches. For similar code, use `match:\"meaning\"`. `callers` shows {shown} of {total} listed rows. {status}{more}"
    ))
}

/// One page before fitting: its rows in order.
pub struct Page<'a> {
    pub mode: &'static str,
    /// `has_more` when known or possible matches are left out of the rows.
    pub found: McpFindWithLines,
    /// For each row, whether its lookup key names it alone, so that the key is its target.
    pub keyed: Vec<bool>,
    pub evidence: Evidence<'a>,
    /// #2104: the first callers of the only exact match, or why they are missing.
    pub callers: Option<Value>,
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
    text_results: bool,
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
    let fits = |emitted, callers| -> Result<Option<Value>, &'static str> {
        let envelope = envelope(id, page, emitted, callers, tiers, root, catching_up)?;
        let bytes = line_bytes_of(NAME, id, &envelope, modern);
        Ok((bytes <= crate::mcp::wire::RESPONSE_BYTES).then_some(envelope))
    };
    if let Some(callers) = &page.callers
        && let Some(envelope) = fits(rows.len(), Some(callers))?
        // A client that shows its model the text may cut a longer one (#1852). Only the callers
        // are kept from it: an answer without them has the limit it always had.
        && (!text_results
            || callers.get("rows").is_none()
            || serde_json::to_vec(&envelope)
                .is_ok_and(|text| text.len() <= crate::mcp::explore::TEXT_PAGE_BYTES))
    {
        return Ok(Some(envelope));
    }
    // Also in place of another reason that is a few bytes longer and doesn't fit.
    let left_out = json!({"omitted":"response_bytes"});
    for emitted in (0..=rows.len()).rev() {
        let callers = page.callers.as_ref().map(|_| &left_out);
        if let Some(envelope) = fits(emitted, callers)? {
            return Ok(Some(envelope));
        }
    }
    Ok(None)
}

fn envelope(
    id: &Value,
    page: &Page<'_>,
    emitted: usize,
    callers: Option<&Value>,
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
    if let (Some(callers), Some(hit)) = (callers, hits.first_mut()) {
        hit.insert("callers".into(), callers.clone());
    }
    let mut defaults = serde_json::Map::new();
    hoist_defaults(hits.iter_mut().collect(), &HOISTED, &mut defaults);

    let clipped = emitted < found.symbols.len();
    let truncated = clipped || found.has_more;
    let note = match &page.evidence {
        Evidence::Exact(_) => callers
            .and_then(callers_note)
            .unwrap_or_else(|| EXACT_NOTE.to_owned()),
        Evidence::Name(_) | Evidence::Ranked(_) => NOTE.to_owned(),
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
