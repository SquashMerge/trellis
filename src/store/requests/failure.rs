//! The typed cause a failed terminal request records (#445).
//!
//! A failed row stores `<code>: <reason>`, the same shape `recovery_blocked` already uses, or
//! the bare `<code>` when none is recorded. The code is an existing typed failure code and the
//! reason comes only from the closed set below, so repository content, paths and error chains
//! never reach `requests.db` or its readers.

/// A typed request failure. `Display` keeps the internal spelling for diagnostics;
/// the terminal row records only `code` and a [`REASONS`] entry.
#[derive(Debug)]
pub(crate) struct TypedFailure {
    pub(crate) code: &'static str,
    pub(crate) detail: String,
}

impl std::fmt::Display for TypedFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code, self.detail)
    }
}

impl std::error::Error for TypedFailure {}

/// The reason for a failure that has no typed cause.
pub(crate) const INTERNAL_REASON: &str = "internal error";
/// The reason for a typed failure whose detail is not in [`REASONS`].
pub(crate) const UNLISTED_REASON: &str = "unlisted detail";
/// Marks a bare code with no recorded reason; the terminal row stores the code alone.
pub(crate) const NO_REASON: &str = "";
const STORAGE_FULL_REASON: &str = "database or disk is full";

/// Every detail Trellis's SCIP capture, admission and import spell for `invalid_request`,
/// `invalid_artifact` and `limit_exceeded` (limit names included), the publication closure
/// checks a semantic import's `index_failed` names (#1603), and the areas a
/// `producer_state_corrupt` failure names. It also maps the detail of any text-spelled code
/// in [`PREFIXED_CODES`]. Byte-sorted for lookup.
const REASONS: &[&str] = &[
    "ambiguous document path",
    "artifact bytes",
    "artifact count",
    "artifact digest",
    "artifact language",
    "artifact length",
    "artifact ordinals",
    "artifact read",
    "artifact totals",
    "artifacts",
    "base batch changed",
    "candidate facts",
    "captured proof document hash mismatch",
    "captured revision not retained",
    "captured source hash",
    "checked-in producer profile",
    "closed descriptor",
    "closed page",
    "competing range tags",
    "coverage artifact",
    "coverage completion",
    "coverage count differs from the requested-language source count",
    "coverage disposition",
    "coverage on an unselected document",
    "decoder context",
    "delta base",
    "derived provenance without staged claim",
    "descriptor bytes",
    "descriptor decoder version",
    "descriptor digest",
    "descriptor format version",
    "diagnostics",
    "document entries",
    "document source binding",
    "duplicate artifact",
    "duplicate binding fact",
    "duplicate call binding fact",
    "duplicate coverage row",
    "duplicate declaration binding fact",
    "duplicate document path",
    "duplicate relationship fact",
    "duplicate semantic symbol key",
    "duplicate source path",
    "empty or reversed SCIP range",
    "extra captured source",
    "field length",
    "field wire type",
    "generation directory",
    "generation origin",
    "head revision changed",
    "index entries",
    "input bytes",
    "invalid document list",
    "invalid role path",
    "lookup steps",
    "message depth",
    "metadata binding",
    "missing artifact document",
    "missing captured source",
    "missing range",
    "mixed legacy/typed range",
    "mixed ranges",
    "native revision components",
    "negative position",
    "non-UTF8 physical root",
    "non-UTF8 role",
    "non-UTF8 source",
    "operation disk growth",
    "output bytes",
    "packed values",
    "page bytes",
    "page digest",
    "page length",
    "page order",
    "page ordinals",
    "page rows",
    "page totals",
    "pages",
    "pickup configuration",
    "position encoding",
    "producer not pinned",
    "producer profile pin",
    "proof on non-fact-bearing coverage",
    "protobuf parse",
    "range column outside source",
    "range components",
    "range line outside source",
    "relationships",
    "reordered page",
    "repeated field",
    "retained descriptor is not a regular file",
    "retained origin",
    "retained run",
    "retained source pages no longer match",
    "retention catalog",
    "retention requires rollback journals",
    "retention schema",
    "reversed range",
    "role outside root",
    "run record",
    "run record identity",
    "selected role absent",
    "selected role is not absolute",
    "semantic import options",
    "semantic row without coverage",
    "semantic row without provenance",
    "signature occurrences",
    "signature position encoding",
    "signature relative path",
    "source document hash or duplicate",
    "source documents",
    "source manifest hash",
    "source read",
    "source row",
    "split codepoint",
    "stage storage",
    "staged rows",
    "staging bytes",
    "symbol roles",
    "symlinked selected role",
    "tool binding",
    "total artifact bytes",
    "total page bytes",
    "truncated field",
    "truncated varint",
    "unbound coverage path",
    "unit expansion",
    "unknown enclosing range variant",
    "unknown enum",
    "unknown field",
    "unknown primary range variant",
    "unknown protobuf field",
    "unlisted document",
    "unsorted coverage rows",
    "unsorted source rows",
    "unsupported input type",
    "varint overflow",
    "wire fields",
];

/// Classify a terminal failure as `(code, reason)`. A typed semantic failure keeps its code
/// and maps its detail into [`REASONS`]; a full disk is `storage_full`; for a semantic import,
/// an untyped error whose message is `<code>` or `<code>: <detail>` for a [`PREFIXED_CODES`]
/// code keeps that code (bare when there is no detail); anything else is `index_failed` with
/// a fixed reason. Only the first typed cause in the chain counts, so the precedence of the
/// error that produced it is unchanged.
pub(crate) fn classify(
    kind: super::RequestKind,
    error: &anyhow::Error,
) -> (&'static str, &'static str) {
    use crate::store::StorageFull;
    // The join's own closure failure (#1603) is `index_failed` with its check; the join
    // spells it without reaching this module.
    if let Some((code, detail)) = error.chain().find_map(|cause| {
        cause
            .downcast_ref::<TypedFailure>()
            .map(|typed| (typed.code, typed.detail.as_str()))
            .or_else(|| {
                cause
                    .downcast_ref::<crate::semantic_records::ClosureFailure>()
                    .map(|closure| ("index_failed", closure.0))
            })
    }) {
        let reason = REASONS
            .binary_search(&detail)
            .map_or(UNLISTED_REASON, |index| REASONS[index]);
        return (code, reason);
    }
    // `typed_storage_full` attaches `StorageFull` as context, which only the error itself
    // downcasts to; a chain element can also be a plain `StorageFull`.
    if error.is::<StorageFull>() || error.chain().any(|cause| cause.is::<StorageFull>()) {
        return ("storage_full", STORAGE_FULL_REASON);
    }
    if kind == super::RequestKind::SemanticImport
        && let Some(found) = prefixed(&error.to_string())
    {
        return found;
    }
    ("index_failed", INTERNAL_REASON)
}

/// The reason a `recovery_blocked` row and reply record for the recovery failure that blocked
/// them (#768). Startup can return raw SQLITE_FULL; otherwise use the reason [`classify`]
/// gives it. Paths and error chains stay out.
pub(crate) fn recovery_blocked_reason(error: &anyhow::Error) -> &'static str {
    if crate::store::sqlite_disk_full(error) {
        STORAGE_FULL_REASON
    } else {
        classify(super::RequestKind::Index, error).1
    }
}

/// The codes a semantic import request may settle with besides `index_failed`.
const PREFIXED_CODES: [&str; 8] = [
    "invalid_request",
    "invalid_artifact",
    "limit_exceeded",
    "capture_unavailable",
    "stale_basis",
    "revision_conflict",
    "root_changed",
    PRODUCER_STATE_CORRUPT,
];
/// Spelled here: the request classifier never reaches producer state.
const PRODUCER_STATE_CORRUPT: &str = "producer_state_corrupt";

/// Parses a plain `<code>` or `<code>: <detail>` message from the producer and request
/// paths, which spell their typed causes as text. The reason is a [`REASONS`] entry or
/// [`UNLISTED_REASON`], so message text never reaches the row.
fn prefixed(message: &str) -> Option<(&'static str, &'static str)> {
    PREFIXED_CODES.iter().find_map(|code| {
        let rest = message.strip_prefix(code)?;
        if rest.is_empty() {
            return Some((*code, NO_REASON));
        }
        let mut detail = rest.strip_prefix(": ")?;
        // Producer state names the corrupt area first; what follows (a SQLite or serde
        // message) varies between runs and never reaches the row.
        if *code == PRODUCER_STATE_CORRUPT {
            detail = detail.split(": ").next().unwrap_or(detail);
        }
        let reason = REASONS
            .binary_search(&detail)
            .map_or(UNLISTED_REASON, |index| REASONS[index]);
        Some((*code, reason))
    })
}

/// Split a stored terminal error into its code and optional reason.
pub fn split_error(stored: &str) -> (&str, Option<&str>) {
    match stored.split_once(": ") {
        Some((code, reason)) => (code, Some(reason)),
        None => (stored, None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::requests::RequestKind;

    fn typed(code: &'static str, detail: &str) -> anyhow::Error {
        TypedFailure {
            code,
            detail: detail.to_owned(),
        }
        .into()
    }

    #[test]
    fn reasons_are_sorted_unique_bounded_and_unambiguous() {
        assert!(REASONS.windows(2).all(|pair| pair[0] < pair[1]));
        for reason in
            REASONS
                .iter()
                .chain([&INTERNAL_REASON, &UNLISTED_REASON, &STORAGE_FULL_REASON])
        {
            assert!(!reason.is_empty() && reason.len() <= 64, "{reason}");
            assert!(!reason.contains(':') && reason.is_ascii(), "{reason}");
        }
    }

    #[test]
    fn typed_failure_keeps_its_code_and_listed_reason() {
        assert_eq!(
            classify(
                RequestKind::Index,
                &typed("invalid_artifact", "empty or reversed SCIP range")
            ),
            ("invalid_artifact", "empty or reversed SCIP range")
        );
        assert_eq!(
            classify(
                RequestKind::Index,
                &typed("limit_exceeded", "output bytes").context("stage write")
            ),
            ("limit_exceeded", "output bytes")
        );
        assert_eq!(
            classify(
                RequestKind::Index,
                &typed("invalid_request", "producer not pinned")
            ),
            ("invalid_request", "producer not pinned")
        );
    }

    /// #1603: a failed publication closure check is `index_failed` with the check as its
    /// reason, never `internal error`; the document it names stays out of the row.
    #[test]
    fn closure_check_failure_keeps_its_check() {
        let error = anyhow::Error::from(crate::semantic_records::ClosureFailure(
            "duplicate relationship fact",
        ))
        .context("staged closure");
        assert_eq!(
            classify(RequestKind::SemanticImport, &error),
            ("index_failed", "duplicate relationship fact")
        );
    }

    #[test]
    fn unlisted_detail_and_untyped_errors_never_record_their_text() {
        let artifact_text = "/home/user/secret.rs: fn leaked() {}";
        assert_eq!(
            classify(
                RequestKind::Index,
                &typed("invalid_artifact", artifact_text)
            ),
            ("invalid_artifact", UNLISTED_REASON)
        );
        assert_eq!(
            classify(
                RequestKind::Index,
                &anyhow::anyhow!("{artifact_text}").context("index publication")
            ),
            ("index_failed", INTERNAL_REASON)
        );
    }

    /// #811: corrupt producer state is its own typed code, never `internal error`, and only
    /// the area it names reaches the row.
    #[test]
    fn producer_state_corrupt_is_typed_with_its_area() {
        for (message, reason) in [
            (
                "producer_state_corrupt: retention schema",
                "retention schema",
            ),
            (
                "producer_state_corrupt: retention catalog: no such table: legacy_languages",
                "retention catalog",
            ),
            (
                "producer_state_corrupt: retained run: expected value at line 1",
                "retained run",
            ),
            ("producer_state_corrupt: /home/user/secret", UNLISTED_REASON),
        ] {
            assert_eq!(
                classify(RequestKind::SemanticImport, &anyhow::anyhow!("{message}")),
                ("producer_state_corrupt", reason),
                "{message}"
            );
        }
        // Other codes keep the whole-detail lookup.
        assert_eq!(
            classify(
                RequestKind::SemanticImport,
                &anyhow::anyhow!("invalid_artifact: protobuf parse: truncated")
            ),
            ("invalid_artifact", UNLISTED_REASON)
        );
    }

    /// #800's admission detail is listed (#811).
    #[test]
    fn ambiguous_document_path_is_a_listed_reason() {
        assert_eq!(
            classify(
                RequestKind::SemanticImport,
                &typed("invalid_artifact", "ambiguous document path")
            ),
            ("invalid_artifact", "ambiguous document path")
        );
    }

    #[test]
    fn storage_full_is_typed() {
        let full = anyhow::Error::new(rusqlite::Error::SqliteFailure(
            rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_FULL),
            Some("database or disk is full".into()),
        ));
        let typed = crate::store::typed_storage_full(full);
        assert_eq!(
            classify(RequestKind::Index, &typed),
            ("storage_full", STORAGE_FULL_REASON)
        );
    }

    #[test]
    fn recovery_blocked_reports_nested_sqlite_full_without_context() {
        let error = anyhow::Error::new(rusqlite::Error::SqliteFailure(
            rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_FULL),
            None,
        ))
        .context("writing /home/user/checkout/index.db")
        .context("startup reconciliation");

        assert_eq!(recovery_blocked_reason(&error), STORAGE_FULL_REASON);
        for kind in [RequestKind::Index, RequestKind::SemanticImport] {
            assert_eq!(classify(kind, &error), ("index_failed", INTERNAL_REASON));
        }
    }

    #[test]
    fn recovery_blocked_keeps_typed_storage_full() {
        let error = anyhow::Error::new(crate::store::StorageFull(())).context("startup");
        assert_eq!(recovery_blocked_reason(&error), STORAGE_FULL_REASON);
    }

    #[test]
    fn recovery_blocked_ignores_other_sqlite_errors() {
        let error = anyhow::Error::new(rusqlite::Error::SqliteFailure(
            rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_IOERR),
            Some(STORAGE_FULL_REASON.into()),
        ))
        .context("startup reconciliation");

        assert_eq!(recovery_blocked_reason(&error), INTERNAL_REASON);
    }

    #[test]
    fn stored_error_splits_at_the_first_separator() {
        assert_eq!(split_error("index_failed"), ("index_failed", None));
        assert_eq!(
            split_error("invalid_artifact: empty or reversed SCIP range"),
            ("invalid_artifact", Some("empty or reversed SCIP range"))
        );
    }
}
