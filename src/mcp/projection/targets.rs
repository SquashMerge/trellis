//! `trellis_search`'s answer (#1744): compact rows whose `target` Explore takes, fitted to
//! the longest prefix within the response frame.
use super::*;
use crate::mcp::search::SearchIndexStatus;
use crate::mcp::target_search::NAME;
use crate::store::mcp_read::McpFindWithLines;
use crate::store::unmeasured::Unmeasured;

/// The row fields a value shared by at least two rows is written once for, in `defaults`.
const HOISTED: [&str; 5] = ["kind", "symbolKind", "role", "path", "matchedBy"];

/// #1935: every answer's note. A list of declarations was read as one of call sites. `kind`
/// keeps the call from waiting for the architecture, as a target of any kind can.
const NOTE: &str = "Declarations only. For callers, pass `target` to trellis_explore with `kind:\"symbol\"`, `aspects:[\"callers\"]`.";
const EXACT_NOTE: &str = "match:\"name\" also lists prefix and substring matches; it takes no role, and with app it scans the same first 500 ranked names.";

/// One page before fitting: its rows in order, each with what matched it.
pub struct Page<'a> {
    pub mode: &'static str,
    /// `has_more` when known or possible matches are left out of the rows.
    pub found: McpFindWithLines,
    pub matched_by: Vec<Vec<&'static str>>,
    pub evidence: Evidence<'a>,
}

/// What an answer says about the matches it does not list.
pub enum Evidence<'a> {
    /// `name`: the documents whose unmeasured source could hold another match (#1674).
    Name(&'a Unmeasured),
    /// `meaning` and `auto`: the retrieval status, and the exact-name tier when the query
    /// took it.
    Ranked(SearchIndexStatus, Option<ExactTier>),
}

/// The exact-name tier: the page's first `rows` rows.
#[derive(Clone, Copy, Debug)]
pub struct ExactTier {
    pub rows: usize,
    pub more: bool,
    pub stopped: bool,
}

impl ExactTier {
    /// The tier's coverage once `emitted` rows of the page fit.
    fn value(self, emitted: usize) -> Value {
        let status = if self.stopped {
            "unknown"
        } else if self.more || emitted < self.rows {
            "more"
        } else {
            "all"
        };
        json!({"status":status,"note":EXACT_NOTE})
    }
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
    if page.matched_by.len() != rows.len() || page.matched_by.iter().any(Vec::is_empty) {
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
        .zip(&page.matched_by)
        .enumerate()
        .map(|(index, (symbol, matched_by))| {
            let declaration = &symbol.symbol.declaration;
            let mut hit = serde_json::Map::new();
            hit.insert("kind".into(), json!("symbol"));
            hit.insert("target".into(), json!(declaration.syntax_id));
            // A declaration without a stable key (#1708) has no label.
            if let Some(label) = &symbol.source.stable_lookup_key {
                hit.insert("label".into(), json!(label));
            }
            hit.insert("name".into(), json!(declaration.name));
            hit.insert("symbolKind".into(), json!(declaration.kind));
            hit.insert("role".into(), json!(declaration.role));
            hit.insert("path".into(), json!(declaration.document.path));
            hit.insert(
                "line".into(),
                json!(symbol.source.lines.map(|lines| lines.start)),
            );
            hit.insert("rank".into(), json!(index + 1));
            hit.insert("matchedBy".into(), json!(matched_by));
            hit
        })
        .collect();
    let mut defaults = serde_json::Map::new();
    hoist_defaults(hits.iter_mut().collect(), &HOISTED, &mut defaults);

    let truncated = emitted < found.symbols.len() || found.has_more;
    let mut data = json!({"match":page.mode,"note":NOTE,"hits":hits});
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
        Evidence::Ranked(index, exact) => {
            // How far the answer's retrieval reached; status and describe name the model.
            data["searchIndex"] = json!({"state":index.state,"declarations":index.declarations,
                "embedded":index.embedded,"lexical":index.lexical,
                "unavailableReason":index.unavailable_reason()});
            if let Some(exact) = exact {
                data["exactName"] = exact.value(emitted);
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
    let reason = if emitted < found.symbols.len() {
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
