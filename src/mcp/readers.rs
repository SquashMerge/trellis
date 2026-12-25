//! One reader per evidence tool (#1053): what each tool reads and projects inside the
//! snapshot `evidence_read` admitted. `run_call` picks the reader; the arguments were
//! validated by `tools::prepare` before any reader is built.

use super::{
    ARCHITECTURE_ANSWER_TIME, CALL_DEFAULT_LIMIT, EvidenceToolRead, app_files, architecture,
    call_graph_failure, lookup_root, producer_failure, projection, show, tools,
    validated_expected_basis, wire,
};
use crate::graph_query::GraphDirection;
use crate::store::mcp_read::McpReferenceScope;
use std::collections::BTreeSet;

/// `trellis_metrics`: one selected-pin query inside the admitted read.
pub(super) fn metrics_read<'a>(
    cx: ReadCx<'a>,
    args: &'a serde_json::Map<String, serde_json::Value>,
) -> Option<EvidenceToolRead<'a>> {
    let options = super::metrics::options(args).expect("validated ranked metrics arguments");
    Some(Box::new(move |runtime, response, _, _| {
        let mut check = || {
            anyhow::ensure!(
                !cx.cancel.load(std::sync::atomic::Ordering::Acquire)
                    && runtime.mcp_clock_now() < cx.deadline,
                "deadline_exceeded: MCP ranked metrics deadline"
            );
            Ok(())
        };
        match runtime
            .ranked_metrics_read(response, &options, &mut check)
            .map_err(|error| response.report_index_failure(error))
        {
            Ok(payload) => Ok(architecture::envelope(
                cx.id,
                serde_json::to_value(payload)?,
            )),
            Err(error)
                if error.is::<crate::http::architecture::ArchitectureBuilding>()
                    && cx
                        .deadline
                        .saturating_duration_since(runtime.mcp_clock_now())
                        > ARCHITECTURE_ANSWER_TIME =>
            {
                Err(error)
            }
            Err(error) if crate::store::cli_read_retryable_contention(&error) => Err(error),
            Err(error) => Ok(super::metrics::failure(cx.id, &error)),
        }
    }))
}

/// What every reader takes from its call: all references or `Copy`.
#[derive(Clone, Copy)]
pub(super) struct ReadCx<'a> {
    pub id: &'a serde_json::Value,
    /// The answering root.
    pub root: &'a std::path::Path,
    pub modern: bool,
    /// `trellis mcp --text-results` (#1825): the client shows the model the answer's text.
    pub text_results: bool,
    pub deadline: std::time::Instant,
    /// When the coordinator accepted the call: `deadline - call_deadline`.
    pub accepted: std::time::Instant,
    pub cancel: &'a std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// The target `trellis_show` checked in its admitted read (#818).
    pub show_target: &'a std::sync::Mutex<
        Option<(
            crate::daemon::view_request::ViewTarget,
            crate::model::IndexPin,
        )>,
    >,
}

/// The architecture tools and the architecture prompt: one store operation per name.
pub(super) fn architecture_read<'a>(
    cx: ReadCx<'a>,
    name: &'a str,
    args: &'a serde_json::Map<String, serde_json::Value>,
) -> Option<EvidenceToolRead<'a>> {
    let ReadCx {
        id,
        deadline,
        cancel,
        ..
    } = cx;
    let kind = architecture::operation(name);
    let arguments = architecture::store_arguments(name, &serde_json::Value::Object(args.clone()));
    // check/explain sample rule evidence per instance (#448). Explain's
    // `limit` sets the sample, in the evaluation too (#985); check's counts
    // instances per page (#725).
    let evidence_limit = match kind {
        "check" => Some(architecture::CHECK_EVIDENCE_SAMPLE),
        "explain" => Some(args.get("limit").map_or(5, |value| {
            wire::uint(value).expect("validated evidence limit") as usize
        })),
        _ => None,
    };
    Some(Box::new(move |runtime, response, _sampled, _query| {
        let mut check = || {
            if cancel.load(std::sync::atomic::Ordering::Acquire)
                || runtime.mcp_clock_now() >= deadline
            {
                anyhow::bail!("deadline_exceeded: architecture projection");
            }
            Ok(())
        };
        match runtime.architecture_tool(response, kind, &arguments, &mut check) {
            Ok(mut payload) => {
                let semantic = architecture::uses_semantic_evidence(&payload);
                if let Some(limit) = evidence_limit {
                    architecture::sample_evidence(&mut payload, limit);
                }
                // #769: check points each sampled instance at explain.
                if kind == "check" {
                    architecture::next_calls(&mut payload);
                }
                if kind == "diff" {
                    architecture::older_diff_hints(&mut payload);
                }
                // #1373 review: a hint answers from the checkout and pin this call read.
                architecture::next_call_context(&mut payload, args);
                Ok(architecture::envelope_with(id, payload, semantic))
            }
            // Time is left for the owner: wait for it outside this read.
            Err(error)
                if error
                    .downcast_ref::<crate::http::architecture::ArchitectureBuilding>()
                    .is_some()
                    && deadline.saturating_duration_since(runtime.mcp_clock_now())
                        > ARCHITECTURE_ANSWER_TIME =>
            {
                Err(error)
            }
            Err(error) if crate::store::cli_read_retryable_contention(&error) => Err(error),
            Err(error) => {
                let mut failure = architecture::failure(id, &error);
                // #837: references read rules only to group by app. A bad
                // rules file is `invalid_rules` there, located by check.
                // #851: so do endpoints, whose failure schema is references'.
                if matches!(kind, "references" | "endpoints")
                    && let Some(error) = failure["error"].as_object_mut()
                {
                    error.remove("diagnostic");
                }
                Ok(failure)
            }
        }
    }))
}

/// `trellis_rules_for` (#1376): the rules file and the paths, with the head's stored roles
/// and retained `Cargo.toml` files (#1569).
/// It reads no architecture core, so it never waits for the owner or answers `building`.
pub(super) fn rules_for_read<'a>(
    cx: ReadCx<'a>,
    args: &'a serde_json::Map<String, serde_json::Value>,
) -> Option<EvidenceToolRead<'a>> {
    let ReadCx {
        id,
        deadline,
        cancel,
        ..
    } = cx;
    let arguments = serde_json::Value::Object(args.clone());
    Some(Box::new(move |runtime, response, _sampled, _query| {
        let mut check = || {
            if cancel.load(std::sync::atomic::Ordering::Acquire)
                || runtime.mcp_clock_now() >= deadline
            {
                anyhow::bail!("deadline_exceeded: rules_for");
            }
            Ok(())
        };
        match response.rules_for(&arguments, &mut check) {
            Ok(payload) => Ok(architecture::rules_for_envelope(id, payload)),
            Err(error) if crate::store::cli_read_retryable_contention(&error) => Err(error),
            Err(error) => Ok(architecture::failure(id, &error)),
        }
    }))
}

/// `trellis_find_symbols`: a query or a stable lookup key, optionally within an app's files.
pub(super) fn find_read<'a>(
    cx: ReadCx<'a>,
    args: &'a serde_json::Map<String, serde_json::Value>,
) -> Option<EvidenceToolRead<'a>> {
    let ReadCx {
        id,
        root,
        modern,
        deadline,
        cancel,
        ..
    } = cx;
    let query = args.get("query").and_then(|value| value.as_str());
    let lookup_key = args.get("lookupKey").and_then(|value| value.as_str());
    let limit = args
        .get("limit")
        .map_or(20, |v| wire::uint(v).expect("validated limit") as usize);
    let compact = args.get("compact").and_then(|v| v.as_bool()) == Some(true);
    let expected = validated_expected_basis(args);
    let app = args.get("app").and_then(|value| value.as_str());
    Some(Box::new(move |runtime, response, sampled, _query| {
        let mut check = || {
            if cancel.load(std::sync::atomic::Ordering::Acquire)
                || runtime.mcp_clock_now() >= deadline
            {
                anyhow::bail!("deadline_exceeded: MCP find deadline");
            }
            Ok(())
        };
        // #851: only declarations in the app's files.
        let files = match app_files(runtime, response, id, app, &mut check)? {
            Ok(files) => files,
            Err(envelope) => return Ok(envelope),
        };
        let found = if let Some(key) = lookup_key {
            let mut found = response.mcp_resolve_lookup_with_lines(key, expected)?;
            if let Some(files) = &files {
                found
                    .symbols
                    .retain(|symbol| files.contains(&symbol.symbol.declaration.document.path));
            }
            found
        } else {
            response.mcp_find_with_lines_in(
                query.expect("validated query"),
                limit,
                expected,
                files.as_deref(),
            )?
        };
        let tiers = response.mcp_language_tiers()?;
        let projected = if lookup_key.is_some() {
            projection::find_lookup(id, found, &tiers, root, sampled, modern, compact)
        } else {
            // #1674: the searched documents whose unmeasured source could hold a match.
            let unmeasured = response.mcp_find_unmeasured(
                query.expect("validated query"),
                files.as_deref(),
                &mut check,
            )?;
            projection::find(
                id,
                found,
                &unmeasured,
                &tiers,
                root,
                sampled,
                modern,
                compact,
            )
        };
        Ok(projected
            .map_err(|error| anyhow::anyhow!(error))?
            .unwrap_or_else(|| tools::failure(id, "range_too_large")))
    }))
}

/// The cancellation and deadline check of a lookup-key miss's candidates (#1702).
fn lookup_check<'a>(
    runtime: &'a crate::daemon::registry::CheckoutRuntime,
    cancel: &'a std::sync::atomic::AtomicBool,
    deadline: std::time::Instant,
) -> impl FnMut() -> anyhow::Result<()> + 'a {
    move || {
        if cancel.load(std::sync::atomic::Ordering::Acquire) || runtime.mcp_clock_now() >= deadline
        {
            anyhow::bail!("deadline_exceeded: MCP lookup deadline");
        }
        Ok(())
    }
}

/// `trellis_declaration`: one declaration by symbol ID or stable lookup key.
pub(super) fn declaration_read<'a>(
    cx: ReadCx<'a>,
    args: &'a serde_json::Map<String, serde_json::Value>,
) -> Option<EvidenceToolRead<'a>> {
    let ReadCx {
        id,
        root,
        modern,
        deadline,
        cancel,
        ..
    } = cx;
    let symbol_id = args.get("symbolId").and_then(|value| value.as_str());
    let lookup_key = args.get("lookupKey").and_then(|value| value.as_str());
    let expected = validated_expected_basis(args);
    let include_body = args.get("includeBody").and_then(|value| value.as_bool()) == Some(true);
    Some(Box::new(move |runtime, response, sampled, _query| {
        let resolved;
        let symbol_id = if let Some(key) = lookup_key {
            resolved = match lookup_root(
                response,
                &mut lookup_check(runtime, cancel, deadline),
                id,
                "trellis_declaration",
                key,
                expected,
                root,
                sampled,
                modern,
            )? {
                Ok(sid) => sid,
                Err(envelope) => return Ok(envelope),
            };
            resolved.as_str()
        } else {
            symbol_id.expect("validated symbol ID")
        };
        Ok(
            match response.mcp_declaration_with_lines(symbol_id, expected, include_body)? {
                Some(found) => projection::declaration(
                    id,
                    found,
                    &response.mcp_language_tiers()?,
                    root,
                    sampled,
                    modern,
                )
                .unwrap_or_else(|| tools::failure(id, "range_too_large")),
                None => tools::failure(id, "not_found"),
            },
        )
    }))
}

/// A call list's validated `offset` (#1700); a safe UInt beyond `usize` is past any end.
fn call_offset(args: &serde_json::Map<String, serde_json::Value>) -> usize {
    args.get("offset")
        .and_then(wire::uint)
        .map_or(0, |offset| usize::try_from(offset).unwrap_or(usize::MAX))
}

/// #1690: whether a call list pages only its producer segments (`segment:"producer"`).
fn producer_segment(args: &serde_json::Map<String, serde_json::Value>) -> bool {
    args.get("segment").and_then(|value| value.as_str()) == Some("producer")
}

/// #1690 (D2): where a call list's page meets its producer reference segment. The stream is
/// the native calls, unless `producer_only`, then the references. `end` is the native
/// segment's length once the native read reached it, and `native` the native rows read for
/// the page. The window starts at the page's offset into the references and holds the rest
/// of the page's `limit`; a page still inside the native segment reads no reference rows but
/// counts them.
fn reference_window(
    producer_only: bool,
    offset: usize,
    limit: usize,
    end: Option<usize>,
    native: usize,
) -> (crate::store::mcp_read::ReferenceWindow, Option<usize>) {
    use crate::store::mcp_read::ReferenceWindow;
    let end = if producer_only { Some(0) } else { end };
    match end {
        Some(end) => (
            ReferenceWindow {
                offset: offset.saturating_sub(end),
                limit: limit.saturating_sub(native),
            },
            Some(end),
        ),
        None => (
            ReferenceWindow {
                offset: 0,
                limit: 0,
            },
            None,
        ),
    }
}

/// #1690: a producer reference read past the reference site bound answers `bounded_work`,
/// never a timeout; any other failure stays the read's error.
fn bounded_references(
    id: &serde_json::Value,
    error: anyhow::Error,
) -> anyhow::Result<serde_json::Value> {
    if tools::bounded_work_message(&error).is_some() {
        Ok(tools::failure_for(id, "bounded_work", &error))
    } else {
        Err(error)
    }
}

/// #1690: the places a callers answer lists as gap candidates that spell its name, for the
/// producer read to say which of them are its producer calls: each one's path, line and first
/// byte.
pub(super) fn gap_candidates(
    unmeasured: &crate::store::unmeasured::Unmeasured,
) -> Vec<(String, u64, std::ops::Range<usize>)> {
    unmeasured
        .textual
        .iter()
        .flat_map(|textual| &textual.candidates)
        .filter(|candidate| candidate.cause == "name")
        .filter_map(|candidate| {
            let written = candidate.written.clone()?;
            Some((candidate.path.clone(), candidate.line, written))
        })
        .collect()
}

/// #1690: an offset past the whole stream, native calls and producer rows.
fn past_stream(
    offset: usize,
    end: Option<usize>,
    references: &crate::store::mcp_read::McpReferenceRelation,
) -> bool {
    end.is_some_and(|end| {
        offset.saturating_sub(end) > references.totals.first().copied().unwrap_or(0)
    })
}

/// `trellis_outgoing_calls`: a declaration's calls with their semantic evidence.
pub(super) fn outgoing_read<'a>(
    cx: ReadCx<'a>,
    args: &'a serde_json::Map<String, serde_json::Value>,
) -> Option<EvidenceToolRead<'a>> {
    let ReadCx {
        id,
        root,
        modern,
        deadline,
        accepted,
        cancel,
        ..
    } = cx;
    let symbol_id = args.get("symbolId").and_then(|value| value.as_str());
    let lookup_key = args.get("lookupKey").and_then(|value| value.as_str());
    let limit = args.get("limit").map_or(CALL_DEFAULT_LIMIT, |v| {
        wire::uint(v).expect("validated limit") as usize
    });
    // #1700: a page continues from `offset`, a previous answer's `page.nextOffset`.
    let offset = call_offset(args);
    let compact = args.get("compact").and_then(|v| v.as_bool()) == Some(true);
    // #665: compact leaves external calls out unless `includeExternal`.
    let include_external = args
        .get("includeExternal")
        .and_then(|v| v.as_bool())
        .unwrap_or(!compact);
    let expected = validated_expected_basis(args);
    let producer = args.get("semanticProducerId").and_then(|v| v.as_str());
    // #1690: `segment:"producer"` reads no native call.
    let producer_only = producer_segment(args);
    Some(Box::new(move |runtime, response, sampled, _query| {
        let resolved;
        let symbol_id = if let Some(key) = lookup_key {
            resolved = match lookup_root(
                response,
                &mut lookup_check(runtime, cancel, deadline),
                id,
                "trellis_outgoing_calls",
                key,
                expected,
                root,
                sampled,
                modern,
            )? {
                Ok(sid) => sid,
                Err(envelope) => return Ok(envelope),
            };
            resolved.as_str()
        } else {
            symbol_id.expect("validated symbol ID")
        };
        // #1690: a producer-only page reads the owner, never its native calls.
        let found = if producer_only {
            response.mcp_outgoing_producer_page(symbol_id, expected)
        } else {
            response.mcp_outgoing_with_lines_excluding(
                symbol_id,
                offset,
                limit,
                (!include_external).then_some(producer),
                producer,
                expected,
                &|| runtime.mcp_hint_clock_now(accepted),
                deadline,
            )
        };
        let found = match found {
            Err(error) if error.is::<crate::store::ProducerNotPublished>() => {
                return Ok(producer_failure(id));
            }
            found => found?,
        };
        let Some(found) = found else {
            return Ok(tools::failure(id, "not_found"));
        };
        let semantic = match response.mcp_call_semantics(
            producer,
            &found.owner.selected.declaration.document,
            found.calls.iter().map(|call| &call.selected.call),
        ) {
            Err(error) if error.is::<crate::store::ProducerNotPublished>() => {
                return Ok(producer_failure(id));
            }
            semantic => semantic?,
        };
        let mut check = || {
            anyhow::ensure!(
                !cancel.load(std::sync::atomic::Ordering::Acquire)
                    && runtime.mcp_clock_now() < deadline,
                "deadline_exceeded: MCP outgoing references"
            );
            Ok(())
        };
        let (window, end) =
            reference_window(producer_only, offset, limit, found.end, found.calls.len());
        let references = match response.mcp_producer_references(
            found.owner.selected.pin,
            producer,
            GraphDirection::Callees,
            &[&found.owner.selected.declaration],
            &McpReferenceScope {
                window,
                ..Default::default()
            },
            &mut check,
        ) {
            Ok(references) => references,
            Err(error) => return bounded_references(id, error),
        };
        // #1700, #1690: an offset past the whole stream is `range_too_large`.
        if past_stream(offset, end, &references) {
            return Ok(tools::failure(id, "range_too_large"));
        }
        let envelope = projection::outgoing_page(
            id,
            found,
            &semantic,
            &response.mcp_language_tiers()?,
            compact,
            projection::Paging::Standalone {
                offset,
                caller_keys: None,
                arguments: Some(args),
                stream: Some(projection::Stream {
                    native: !producer_only,
                    references: &references,
                    emitted: 0,
                }),
            },
            root,
            sampled,
            modern,
        )
        .map_err(anyhow::Error::msg)?;
        Ok(envelope.unwrap_or_else(|| tools::failure(id, "range_too_large")))
    }))
}

/// `trellis_incoming_calls`: a declaration's callers with their semantic evidence.
pub(super) fn incoming_read<'a>(
    cx: ReadCx<'a>,
    args: &'a serde_json::Map<String, serde_json::Value>,
) -> Option<EvidenceToolRead<'a>> {
    let ReadCx {
        id,
        root,
        modern,
        deadline,
        cancel,
        ..
    } = cx;
    let symbol_id = args.get("symbolId").and_then(|value| value.as_str());
    let lookup_key = args.get("lookupKey").and_then(|value| value.as_str());
    let limit = args.get("limit").map_or(CALL_DEFAULT_LIMIT, |v| {
        wire::uint(v).expect("validated limit") as usize
    });
    // #1700: a page continues from `offset`, a previous answer's `page.nextOffset`.
    let offset = call_offset(args);
    let compact = args.get("compact").and_then(|v| v.as_bool()) == Some(true);
    // #1638 (owner ruling 2026-12-10): `pointsElsewhere` callers are left out unless asked.
    let include_elsewhere = args.get("includeElsewhere").and_then(|v| v.as_bool()) == Some(true);
    let expected = validated_expected_basis(args);
    let producer = args.get("semanticProducerId").and_then(|v| v.as_str());
    // #1690: `segment:"producer"` lists no native caller.
    let producer_only = producer_segment(args);
    Some(Box::new(move |runtime, response, sampled, _query| {
        let resolved;
        let symbol_id = if let Some(key) = lookup_key {
            resolved = match lookup_root(
                response,
                &mut lookup_check(runtime, cancel, deadline),
                id,
                "trellis_incoming_calls",
                key,
                expected,
                root,
                sampled,
                modern,
            )? {
                Ok(sid) => sid,
                Err(envelope) => return Ok(envelope),
            };
            resolved.as_str()
        } else {
            symbol_id.expect("validated symbol ID")
        };
        // #724: callers proven bound elsewhere are left out while the
        // ranked callers are scanned; the deadline bounds that scan.
        let mut check = || {
            if cancel.load(std::sync::atomic::Ordering::Acquire)
                || runtime.mcp_clock_now() >= deadline
            {
                anyhow::bail!("deadline_exceeded: MCP incoming calls deadline");
            }
            Ok(())
        };
        // #1690: a producer-only page reads the declaration, never its native callers.
        let found = if producer_only {
            response.mcp_incoming_producer_page(symbol_id, expected)
        } else {
            response.mcp_incoming_excluding_bound_elsewhere(
                symbol_id,
                offset,
                limit,
                expected,
                producer,
                include_elsewhere,
                &mut check,
            )
        };
        let found = match found {
            Err(error) if error.is::<crate::store::ProducerNotPublished>() => {
                return Ok(producer_failure(id));
            }
            found => found?,
        };
        let Some(found) = found else {
            return Ok(tools::failure(id, "not_found"));
        };
        let semantic = match response.mcp_call_semantics(
            producer,
            &found.selected.selected.declaration.document,
            found.calls.iter().map(|call| &call.call),
        ) {
            Err(error) if error.is::<crate::store::ProducerNotPublished>() => {
                return Ok(producer_failure(id));
            }
            semantic => semantic?,
        };
        // #1671, #1700: a compact caller row names its caller by the key Explore accepts.
        let keys = if compact {
            let pin = found.selected.selected.pin;
            let callers = || found.calls.iter().map(|call| &call.caller);
            let mut keys = response.mcp_stable_lookup_keys(callers(), pin)?;
            // #1852: a closure takes the key of its nearest named function.
            keys.extend(response.mcp_closure_lookup_keys(callers(), pin)?);
            keys
        } else {
            Default::default()
        };
        let (window, end) =
            reference_window(producer_only, offset, limit, found.end, found.calls.len());
        let candidates = gap_candidates(&found.unmeasured);
        let references = match response.mcp_producer_references(
            found.selected.selected.pin,
            producer,
            GraphDirection::Callers,
            &[&found.selected.selected.declaration],
            &McpReferenceScope {
                window,
                candidates: &candidates,
                ..Default::default()
            },
            &mut check,
        ) {
            Ok(references) => references,
            Err(error) => return bounded_references(id, error),
        };
        // #1700, #1690: an offset past the whole stream is `range_too_large`.
        if past_stream(offset, end, &references) {
            return Ok(tools::failure(id, "range_too_large"));
        }
        let envelope = projection::incoming_page(
            id,
            found,
            &semantic,
            &response.mcp_language_tiers()?,
            compact,
            projection::Paging::Standalone {
                offset,
                caller_keys: Some(&keys),
                arguments: Some(args),
                stream: Some(projection::Stream {
                    native: !producer_only,
                    references: &references,
                    emitted: 0,
                }),
            },
            root,
            sampled,
            modern,
        )
        .map_err(anyhow::Error::msg)?;
        Ok(envelope.unwrap_or_else(|| tools::failure(id, "range_too_large")))
    }))
}

/// The part of a call graph's deadline kept back from its expansion (#1701): the node proofs,
/// the unmeasured probe and the projection run in it after a budget cut.
const GRAPH_RESERVE: std::time::Duration = std::time::Duration::from_millis(1500);

/// `trellis_call_graph`: the rooted call graph, optionally within an app's files.
pub(super) fn call_graph_read<'a>(
    cx: ReadCx<'a>,
    args: &'a serde_json::Map<String, serde_json::Value>,
) -> Option<EvidenceToolRead<'a>> {
    let ReadCx {
        id,
        root,
        modern,
        deadline,
        cancel,
        ..
    } = cx;
    let query = tools::call_graph_query(&serde_json::Value::Object(args.clone()));
    let direction = if args.get("direction").and_then(|value| value.as_str()) == Some("callers") {
        crate::graph_query::GraphDirection::Callers
    } else {
        crate::graph_query::GraphDirection::Callees
    };
    let compact = args.get("compact").and_then(|v| v.as_bool()) == Some(true);
    let lookup_key = args.get("lookupKey").and_then(|value| value.as_str());
    let expected = validated_expected_basis(args);
    let app = args.get("app").and_then(|value| value.as_str());
    Some(Box::new(move |runtime, response, sampled, _query| {
        let mut query = query.clone();
        // #851: the reached declarations must be within the app's files.
        let mut app_check = || {
            if cancel.load(std::sync::atomic::Ordering::Acquire)
                || runtime.mcp_clock_now() >= deadline
            {
                anyhow::bail!("deadline_exceeded: MCP call graph deadline");
            }
            Ok(())
        };
        query.app_paths = match app_files(runtime, response, id, app, &mut app_check)? {
            Ok(files) => files,
            Err(envelope) => return Ok(envelope),
        };
        if let Some(key) = lookup_key {
            query.root_syntax_id = match lookup_root(
                response,
                &mut lookup_check(runtime, cancel, deadline),
                id,
                "trellis_call_graph",
                key,
                expected,
                root,
                sampled,
                modern,
            )? {
                Ok(sid) => sid,
                Err(envelope) => return Ok(envelope),
            };
        }
        // #1701: the expansion stops at a soft budget, leaving the reserve for the proofs,
        // the unmeasured probe and the projection, and answers the graph built so far.
        // Cancellation and the call deadline still abort it.
        let budget = deadline.checked_sub(GRAPH_RESERVE).unwrap_or(deadline);
        let mut expand = || {
            let now = runtime.mcp_clock_now();
            if cancel.load(std::sync::atomic::Ordering::Acquire) || now >= deadline {
                anyhow::bail!("deadline_exceeded: MCP call graph deadline");
            }
            if now >= budget {
                return Err(crate::graph_query::GraphBudget.into());
            }
            Ok(())
        };
        // #1687: the unscoped answer; `projection::call_graph` scopes it with the probe below.
        let mut answer = response.graph_query_reading(
            &query,
            direction,
            expected,
            &mut expand,
            direction == crate::graph_query::GraphDirection::Callers,
        )?;
        let mut check = || {
            if cancel.load(std::sync::atomic::Ordering::Acquire)
                || runtime.mcp_clock_now() >= deadline
            {
                anyhow::bail!("deadline_exceeded: MCP call graph deadline");
            }
            Ok(())
        };
        if let Err(error) = &answer.outcome {
            return Ok(call_graph_failure(id, error));
        }
        let stable_lookup_key = response.mcp_stable_lookup_key(&query.root_syntax_id, expected)?;
        // #715: compact nodes keep their stable lookup keys; #1701: so do the nodes the
        // completeness names.
        let node_keys = match &answer.outcome {
            Ok(result) => {
                let named = projection::graph_named_nodes(result);
                let mut keys = response.mcp_stable_lookup_keys(
                    result
                        .nodes
                        .iter()
                        .map(|node| &node.declaration)
                        .filter(|node| compact || named.contains(node.syntax_id.as_str())),
                    answer.basis,
                )?;
                // #1855: a closure takes the key of its nearest named function.
                keys.extend(response.mcp_closure_lookup_keys(
                    result.nodes.iter().map(|node| &node.declaration),
                    answer.basis,
                )?);
                keys
            }
            Err(_) => Default::default(),
        };
        // #1674: unmeasured source that could hold a site of an expanded node.
        let unmeasured = match &answer.outcome {
            Ok(result) => response.mcp_graph_unmeasured(result, answer.basis, &mut check)?,
            Err(_) => Default::default(),
        };
        // #1690 (D4): the pinned per-subject handoff of the producer rows, its header
        // reserved before the native fit.
        let handoff = projection::Handoff::new(args, direction, answer.basis, query.include_tests)
            .ok_or_else(|| anyhow::anyhow!("store_unavailable: producer handoff arguments"))?;
        let envelope = projection::call_graph_reserving(
            id,
            &mut answer,
            &unmeasured,
            stable_lookup_key.as_deref(),
            &node_keys,
            &response.mcp_language_tiers()?,
            compact,
            root,
            sampled,
            modern,
            Some(&handoff.reserve()),
        )
        .map_err(anyhow::Error::msg)?;
        let Some(envelope) = envelope else {
            return Ok(tools::failure(id, "range_too_large"));
        };
        let result = answer.outcome.as_ref().expect("successful native graph");
        let retained = envelope["data"]["result"]["nodes"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|node| node["declaration"]["syntaxId"].as_str())
            .collect::<BTreeSet<_>>();
        let subjects = graph_reference_subjects(result, &retained);
        let documents = match &query.app_paths {
            Some(paths) if !subjects.is_empty() => Some(
                response
                    .mcp_native_documents(Some(answer.basis), &mut check)?
                    .into_iter()
                    .filter(|key| paths.contains(&key.path))
                    .collect(),
            ),
            _ => None,
        };
        let references = match response.mcp_producer_references(
            answer.basis,
            query.semantic_producer_id.as_deref(),
            direction,
            &subjects,
            &McpReferenceScope {
                documents: documents.as_ref(),
                include_tests: query.include_tests,
                test_root: Some(&query.root_syntax_id),
                window: crate::store::mcp_read::ReferenceWindow {
                    offset: 0,
                    limit: projection::GRAPH_REFERENCE_ROWS,
                },
                ..Default::default()
            },
            &mut check,
        ) {
            Ok(references) => references,
            Err(error) => return bounded_references(id, error),
        };
        projection::with_graph_references(envelope, modern, &references, &subjects, &handoff)
            .map_err(anyhow::Error::msg)
    }))
}

fn graph_reference_subjects<'a>(
    result: &'a crate::graph_query::GraphResult,
    retained: &BTreeSet<&str>,
) -> Vec<&'a crate::native_records::Declaration> {
    // #1701: the expansion records the nodes whose relation it searched below the depth
    // bound. A deadline cut leaves admitted nodes unsearched, and dispatch targets and leaves
    // at the depth limit are never searched, so only recorded, still-retained nodes are
    // reference subjects; admission order and depth do not prove a search.
    let expanded: BTreeSet<&str> = result.expanded.iter().map(String::as_str).collect();
    // #1855: a function's outgoing references include those of the closures it contains.
    let contained: BTreeSet<&str> = result
        .contains
        .iter()
        .filter(|_| result.request.direction == GraphDirection::Callees)
        .map(|step| step.to.as_str())
        .collect();
    result
        .nodes
        .iter()
        .map(|node| &node.declaration)
        .filter(|declaration| {
            let id = declaration.syntax_id.as_str();
            retained.contains(id) && expanded.contains(id) && !contained.contains(id)
        })
        .collect()
}

/// `trellis_show`: checks the target and leaves it in `show_target` for the finished read.
pub(super) fn show_read<'a>(
    cx: ReadCx<'a>,
    args: &'a serde_json::Map<String, serde_json::Value>,
) -> Option<EvidenceToolRead<'a>> {
    let ReadCx {
        id, show_target, ..
    } = cx;
    let request = show::Request::from_arguments(args);
    let expected = validated_expected_basis(args);
    Some(Box::new(move |_, response, _sampled, _query| {
        *show_target.lock().unwrap() = None;
        Ok(match show::check(id, &request, expected, response)? {
            show::Checked::Answer(envelope) => envelope,
            show::Checked::Show(envelope, target, pin) => {
                *show_target.lock().unwrap() = Some((target, pin));
                envelope
            }
        })
    }))
}

/// `trellis_read_source`: one line range of one file.
pub(super) fn source_read<'a>(
    cx: ReadCx<'a>,
    args: &'a serde_json::Map<String, serde_json::Value>,
) -> Option<EvidenceToolRead<'a>> {
    let ReadCx {
        id, root, modern, ..
    } = cx;
    let path = args["path"].as_str().expect("validated source path");
    let start = wire::uint(&args["startLine"]).expect("validated source start");
    let end = wire::uint(&args["endLine"]).expect("validated source end");
    let expected_hash = args.get("expectedContentHash").and_then(|v| v.as_str());
    let expected = validated_expected_basis(args);
    Some(Box::new(
        move |_, response, sampled, _query| match response.mcp_source(
            path,
            start,
            end,
            expected,
            expected_hash,
        ) {
            Ok(Some(found)) => Ok(projection::source(id, found, root, sampled, modern)
                .unwrap_or_else(|| tools::failure(id, "range_too_large"))),
            Ok(None) => Ok(tools::failure(id, "not_found")),
            Err(error)
                if !crate::store::cli_read_retryable_contention(&error)
                    && error.to_string().starts_with("revision conflict:")
                    && error.to_string().contains("content hash") =>
            {
                let mut envelope = tools::failure(id, "revision_conflict");
                if let Some(hash) = response.mcp_source_hash(path)? {
                    envelope["error"]["currentContentHash"] = serde_json::json!(hash);
                }
                Ok(envelope)
            }
            Err(error) => Err(error),
        },
    ))
}
