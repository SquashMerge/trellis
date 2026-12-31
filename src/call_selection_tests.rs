//! The binding selection that Explore's `callers` and `callees`, the CLI, the Sequence view and
//! line navigation share: one measured call, its published rows and the target they give.
use super::*;
use crate::model::{IndexPin, SemanticProjection, SemanticStatus};

const REV: &str = "revision:v2:r2";
const CALL: &str = "occ:v2:00000000000000000000000000000010";
const HERE: &str = "src/lib.rs";
const THERE: &str = "src/other.rs";

fn sid(n: u64) -> String {
    format!("sid:v1:{n:032x}")
}

fn key(path: &str) -> DocumentKey {
    DocumentKey {
        source_set_id: "source-set:v1:s".into(),
        language: "rust".into(),
        path: path.into(),
    }
}

fn internal(n: u64, path: &str) -> Target {
    Target::Internal {
        syntax_id: sid(n),
        document: key(path),
        revision_id: REV.into(),
    }
}

/// One published row of the call.
#[derive(Clone)]
struct Row {
    call_id: Option<&'static str>,
    target: Option<Target>,
    candidates: Vec<Target>,
    possible: Vec<Target>,
    resolution: Resolution,
    dispatch: Dispatch,
    stale_target: Option<bool>,
    freshness: Freshness,
}

fn direct(n: u64) -> Row {
    Row {
        call_id: Some(CALL),
        target: Some(internal(n, HERE)),
        candidates: vec![],
        possible: vec![],
        resolution: Resolution::Resolved,
        dispatch: Dispatch::Direct,
        stale_target: Some(false),
        freshness: Freshness::Fresh,
    }
}

fn ambiguous() -> Row {
    Row {
        target: None,
        candidates: vec![internal(2, HERE), internal(3, HERE)],
        resolution: Resolution::Ambiguous,
        stale_target: None,
        ..direct(0)
    }
}

fn unresolved() -> Row {
    Row {
        target: None,
        resolution: Resolution::Unresolved,
        stale_target: None,
        ..direct(0)
    }
}

fn external() -> Row {
    Row {
        target: Some(Target::External {
            symbol: sem::SymbolKey {
                scheme: sem::SymbolScheme::Scip,
                symbol: "ext".into(),
                scope: sem::SymbolScope::Global,
                document: None,
            },
        }),
        resolution: Resolution::External,
        stale_target: None,
        ..direct(0)
    }
}

fn document(rows: &[(&str, Row)]) -> SemanticDocument {
    SemanticDocument {
        projection: None,
        coverage: sem::Coverage {
            producer_id: "scip-test".into(),
            language: sem::Language::Rust,
            source_set_id: key(HERE).source_set_id,
            document_path: HERE.into(),
            revision_id: REV.into(),
            requested: true,
            selected: true,
            state: CoverageState::Complete,
            supported_roles: vec![],
            observed_roles: vec![],
            diagnostic: None,
            reasons: None,
        },
        provenance: rows
            .iter()
            .map(|(id, row)| {
                let proof = sem::Provenance {
                    id: (*id).into(),
                    producer_id: "scip-test".into(),
                    document: key(HERE),
                    revision_id: REV.into(),
                    content_hash: "h".into(),
                    evidence_kind: sem::EvidenceKind::SemanticReference,
                    basis: None,
                    freshness: row.freshness,
                    derived_from: None,
                };
                (proof.id.clone(), proof)
            })
            .collect(),
        call_bindings: rows
            .iter()
            .map(|(id, row)| CallBinding {
                call_id: row.call_id.map(Into::into),
                join: sem::Join {
                    anchor: sem::MeasuredAnchor {
                        document: key(HERE),
                        revision_id: REV.into(),
                        // Not the proof's hash: only the proof's freshness judges a row.
                        content_hash: "current".into(),
                        range: native::Range { start: 0, end: 1 },
                        kind: sem::JoinKind::Callee,
                    },
                    status: sem::JoinStatus::Exact,
                    candidate_ids: vec![CALL.into()],
                    diagnostic: None,
                },
                resolution: row.resolution,
                declared_target: row.target.clone(),
                candidates: row.candidates.clone(),
                dispatch: row.dispatch,
                possible_dispatch: row.possible.clone(),
                possible_dispatch_complete: false,
                stale_target: row.stale_target,
                provenance_id: (*id).into(),
            })
            .collect(),
        declaration_bindings: vec![],
        symbols: vec![],
        type_relationships: vec![],
    }
}

/// Where each declaration is in the selected snapshot, and the documents whose recorded basis
/// is not an eligible older one.
struct Source {
    locations: BTreeMap<String, DocumentKey>,
    pending: BTreeMap<DocumentKey, BoundaryReason>,
}

impl GraphSource for Source {
    fn declares(&mut self, syntax_id: &str, document: &DocumentKey) -> Result<bool> {
        Ok(self.locations.get(syntax_id) == Some(document))
    }
    fn projection_endpoint(
        &mut self,
        _: &SemanticProjection,
        _: &str,
        document: &DocumentKey,
    ) -> Result<Option<BoundaryReason>> {
        Ok(self.pending.get(document).copied())
    }
}

/// The declarations 2 and 3 in the calling file, and 4 in another one.
fn source() -> Source {
    Source {
        locations: BTreeMap::from([
            (sid(2), key(HERE)),
            (sid(3), key(HERE)),
            (sid(4), key(THERE)),
        ]),
        pending: BTreeMap::new(),
    }
}

fn call() -> native::Call {
    native::Call {
        id: CALL.into(),
        owner_syntax_id: sid(1),
        ordinal: 0,
        document: key(HERE).into(),
        revision_id: REV.into(),
        range: native::Range { start: 0, end: 1 },
        callee_range: None,
        spelling: Some("callee".into()),
        region_ids: vec![],
        provenance_id: "native".into(),
    }
}

/// The boundary, the exact target and the provenance ID of the representing row.
type Judged = (BoundaryReason, Option<String>, Option<String>);

fn judge_in(semantic: Option<&SemanticDocument>, source: &mut Source) -> Result<Judged> {
    let judged = call_disposition(semantic, &call(), source)?;
    Ok((
        judged.boundary_reason,
        judged.exact_target.map(|(id, _)| id.clone()),
        judged.selected.map(|(row, _)| row.provenance_id.clone()),
    ))
}

fn judge(rows: &[(&str, Row)]) -> Judged {
    judge_in(Some(&document(rows)), &mut source()).unwrap()
}

fn reason(row: Row) -> BoundaryReason {
    judge(&[("p", row)]).0
}

#[test]
fn only_a_fresh_static_binding_to_a_located_target_is_followed() {
    for dispatch in [Dispatch::Direct, Dispatch::Constructor] {
        let judged = judge(&[(
            "p",
            Row {
                dispatch,
                ..direct(2)
            },
        )]);
        assert_eq!(judged.0, BoundaryReason::None);
        assert_eq!(judged.1, Some(sid(2)));
    }
    for dispatch in [
        Dispatch::Virtual,
        Dispatch::Interface,
        Dispatch::Dynamic,
        Dispatch::Unknown,
    ] {
        let row = Row {
            dispatch,
            possible: vec![internal(3, HERE)],
            ..direct(2)
        };
        assert_eq!(reason(row), BoundaryReason::Dispatch, "{dispatch:?}");
    }
    assert_eq!(reason(ambiguous()), BoundaryReason::Ambiguous);
    assert_eq!(reason(unresolved()), BoundaryReason::Unresolved);
    assert_eq!(reason(external()), BoundaryReason::External);

    // Freshness comes before every other reason.
    for freshness in [Freshness::PossiblyStale, Freshness::Stale] {
        for row in [direct(2), ambiguous(), external()] {
            assert_eq!(
                reason(Row { freshness, ..row }),
                BoundaryReason::Stale,
                "{freshness:?}"
            );
        }
    }
    for stale_target in [None, Some(true)] {
        let row = Row {
            stale_target,
            ..direct(2)
        };
        assert_eq!(reason(row), BoundaryReason::Stale, "{stale_target:?}");
    }
    // A target that isn't in the snapshot, or is in another document than the row says.
    for n in [9, 4] {
        let judged = judge(&[("p", direct(n))]);
        assert_eq!((judged.0, judged.1), (BoundaryReason::Stale, None), "{n}");
    }
}

#[test]
fn a_call_without_usable_evidence_is_missing_evidence() {
    let missing = (BoundaryReason::MissingEvidence, None, None);
    assert_eq!(judge_in(None, &mut source()).unwrap(), missing);
    assert_eq!(judge(&[]), missing);
    let unjoined = Row {
        call_id: None,
        ..direct(2)
    };
    assert_eq!(judge(&[("p", unjoined)]), missing);
    for (state, selected) in [
        (CoverageState::Failed, true),
        (CoverageState::Omitted, true),
        (CoverageState::Unsupported, true),
        (CoverageState::NotRequested, true),
        (CoverageState::Complete, false),
    ] {
        let mut semantic = document(&[("p", direct(2))]);
        semantic.coverage.state = state;
        semantic.coverage.selected = selected;
        assert_eq!(
            judge_in(Some(&semantic), &mut source()).unwrap(),
            missing,
            "{state:?}"
        );
    }
}

/// #1102: several producer facts at one call that agree on its target are one resolved call. A
/// fact that names no target doesn't contradict one that does, in any order.
#[test]
fn agreeing_rows_are_one_resolved_call() {
    let resolved = |by: &str| (BoundaryReason::None, Some(sid(2)), Some(by.to_string()));
    assert_eq!(
        judge(&[("p2", direct(2)), ("p1", direct(2))]),
        resolved("p1")
    );
    assert_eq!(
        judge(&[("p1", unresolved()), ("p2", direct(2))]),
        resolved("p2")
    );
    assert_eq!(
        judge(&[("p2", direct(2)), ("p1", unresolved())]),
        resolved("p2")
    );
    assert_eq!(
        judge(&[("p3", ambiguous()), ("p1", ambiguous())]),
        (BoundaryReason::Ambiguous, None, Some("p1".into()))
    );
}

/// What publication rejects stays corruption on read: rows of one call that assert more than
/// one target must all be ambiguous.
#[test]
fn contradictory_rows_for_one_call_are_corruption() {
    for (case, first, second) in [
        ("two targets", direct(2), direct(3)),
        ("resolved and external", direct(2), external()),
        ("ambiguous and resolved", ambiguous(), direct(2)),
        ("ambiguous and external", ambiguous(), external()),
    ] {
        let error = judge_in(
            Some(&document(&[("p1", first), ("p2", second)])),
            &mut source(),
        )
        .unwrap_err();
        assert_eq!(
            error.downcast_ref::<GraphIntegrity>(),
            Some(&GraphIntegrity(
                "contradictory call bindings match one call".into()
            )),
            "{case}"
        );
    }
}

/// #1102, #1310: minted provenance IDs change with the build, so they never pick the row. The
/// raw fact's digest does, and where that ties, the raw proof's own identity.
#[test]
fn the_representative_follows_the_raw_fact_not_the_provenance_id() {
    let by_digest = [("raw-1", "cc"), ("raw-2", "aa"), ("raw-3", "bb")];
    let by_proof = [("raw-3", "aa"), ("raw-1", "aa"), ("raw-2", "aa")];
    for (facts, expected) in [(by_digest, "raw-2"), (by_proof, "raw-1")] {
        for row in [ambiguous(), direct(2)] {
            // Two builds of the same evidence: the same raw facts under swapped IDs.
            for ids in [["p1", "p2", "p3"], ["p3", "p1", "p2"]] {
                let mut semantic = document(&ids.map(|id| (id, row.clone())));
                for (id, (raw, digest)) in ids.iter().zip(facts) {
                    semantic.provenance.get_mut(*id).unwrap().derived_from =
                        Some(sem::DerivedFrom {
                            provenance_id: raw.into(),
                            record_kind: sem::RecordKind::Occurrence,
                            fact_digest: digest.repeat(32),
                        });
                }
                let chosen = judge_in(Some(&semantic), &mut source()).unwrap().2.unwrap();
                let raw = semantic.provenance[&chosen].derived_from.as_ref().unwrap();
                assert_eq!(raw.provenance_id, expected);
            }
        }
    }
}

fn at_basis(status: SemanticStatus, row: Row) -> SemanticDocument {
    let generation = "123e4567-e89b-42d3-a456-426614174000".parse().unwrap();
    let pin = |index_revision| IndexPin {
        index_generation: generation,
        index_revision,
    };
    SemanticDocument {
        projection: Some(SemanticProjection {
            current_pin: pin(2),
            semantic_basis_pin: pin(1),
            basis_native_revision_id: REV.into(),
            semantic_status: status,
        }),
        ..document(&[("p", row)])
    }
}

/// Evidence read at an older basis is followed only when the calling document and every target
/// that a row names, the possible ones too, are eligible at that basis.
#[test]
fn an_older_basis_is_checked_at_every_target() {
    let judge = |semantic: &SemanticDocument, pending: &[(&str, BoundaryReason)]| {
        let mut source = source();
        source
            .pending
            .extend(pending.iter().map(|(path, reason)| (key(path), *reason)));
        let judged = judge_in(Some(semantic), &mut source).unwrap();
        (judged.0, judged.1)
    };
    let to_other = Row {
        target: Some(internal(4, THERE)),
        ..direct(4)
    };
    let older = at_basis(SemanticStatus::OlderBasis, to_other.clone());
    assert_eq!(judge(&older, &[]), (BoundaryReason::None, Some(sid(4))));
    for path in [HERE, THERE] {
        for reason in [BoundaryReason::CatchingUp, BoundaryReason::NeedsReimport] {
            assert_eq!(judge(&older, &[(path, reason)]), (reason, None), "{path}");
        }
    }
    let possible = at_basis(
        SemanticStatus::OlderBasis,
        Row {
            possible: vec![internal(4, THERE)],
            ..direct(2)
        },
    );
    assert_eq!(judge(&possible, &[]), (BoundaryReason::None, Some(sid(2))));
    assert_eq!(
        judge(&possible, &[(THERE, BoundaryReason::CatchingUp)]),
        (BoundaryReason::CatchingUp, None)
    );
    // A target recorded at another revision than the basis.
    let mut elsewhere = older.clone();
    elsewhere
        .projection
        .as_mut()
        .unwrap()
        .basis_native_revision_id = "revision:v2:r1".into();
    assert_eq!(judge(&elsewhere, &[]), (BoundaryReason::CatchingUp, None));
    // A document that is itself catching up gives no target.
    let pending = at_basis(SemanticStatus::CatchingUp, to_other);
    assert_eq!(judge(&pending, &[]), (BoundaryReason::CatchingUp, None));
}

/// At an older basis a possibly stale row keeps the reason that a fresh one has; a stored stale
/// proof or stale target is still a stale boundary.
#[test]
fn an_older_basis_keeps_every_reason_but_a_stored_stale_one() {
    let dispatched = Row {
        dispatch: Dispatch::Virtual,
        possible: vec![internal(3, HERE)],
        ..direct(2)
    };
    let stale_target = Row {
        stale_target: Some(true),
        ..direct(2)
    };
    let judged = |row: &Row, freshness| {
        let row = Row {
            freshness,
            ..row.clone()
        };
        let semantic = at_basis(SemanticStatus::OlderBasis, row);
        judge_in(Some(&semantic), &mut source()).unwrap().0
    };
    let rows = [
        (direct(2), BoundaryReason::None),
        (ambiguous(), BoundaryReason::Ambiguous),
        (unresolved(), BoundaryReason::Unresolved),
        (external(), BoundaryReason::External),
        (dispatched, BoundaryReason::Dispatch),
        (stale_target, BoundaryReason::Stale),
    ];
    let seen: Vec<_> = rows
        .iter()
        .map(|(row, _)| {
            [Freshness::PossiblyStale, Freshness::Stale].map(|freshness| judged(row, freshness))
        })
        .collect();
    let expected: Vec<_> = rows
        .iter()
        .map(|(_, reason)| [*reason, BoundaryReason::Stale])
        .collect();
    assert_eq!(seen, expected);
}

/// #483: a language takes the only published producer that covers it, and otherwise says why it
/// shows syntax.
#[test]
fn a_language_takes_its_only_producer() {
    let producers = DefaultProducers::from_published(
        [
            ("one", "rust"),
            ("one", "typescript"),
            ("two", "typescript"),
            ("two", "python"),
        ]
        .map(|(producer, language)| (producer.to_string(), Some(language.to_string()))),
    );
    assert_eq!(producers.producer("rust"), Some("one"));
    assert_eq!(producers.note("rust"), None);
    assert_eq!(producers.producer("typescript"), None);
    assert_eq!(
        producers.note("typescript"),
        Some(multiple_producers_note("typescript"))
    );
    assert_eq!(producers.note("go"), Some(LANGUAGE_NOTE.into()));
    assert_eq!(
        producers.languages(),
        BTreeSet::from(["python".into(), "rust".into()])
    );
    assert_eq!(
        DefaultProducers::default().note("rust"),
        Some(NO_PRODUCER_NOTE.into())
    );
}
