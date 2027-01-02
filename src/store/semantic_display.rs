//! Semantic bindings shown by the CLI query, the MCP call tools, status and methods (#467).
//!
//! Every read surface selects producers with [`select_producers`] (owner ruling 2026-10-30,
//! #483, amending #392/#409): an explicit published producer for the languages it covers,
//! else, for each document's language, the sole published producer whose profile covers
//! that language. A language that two or more cover shows syntax only, with a note.
//! Producers are never merged. Bindings are selected by the call-graph engine's
//! `call_disposition`, the reader that MCP, the CLI, sequence and line navigation share
//! (#466).
use super::*;
use crate::{
    call_selection::{
        self as engine, DefaultProducers, GraphIntegrity, GraphSource, SemanticDocument,
    },
    model::{BoundaryReason, SemanticState},
    native_records::DocumentKey,
    semantic_records as sem,
};
use serde_json::json;

#[cfg(feature = "test-support")]
pub(super) fn selected_reference_evidence(
    db: &Connection,
    revision: &str,
    producer: &str,
) -> Result<sem::ProducerReferenceEvidence> {
    let mut statement = db.prepare_cached(
        "SELECT c.tuple_id FROM semantic_coverage c \
         JOIN semantic_payloads p ON p.payload_id=c.payload_id \
         JOIN revision_documents d ON d.revision_id=c.revision_id AND d.language=c.language AND d.path=c.path \
         JOIN document_versions v ON v.vid=d.vid AND v.id=p.version_id \
         WHERE c.revision_id=?1 AND c.producer_id=?2 AND c.selected=1 AND c.state IN ('complete','partial') \
         AND NOT EXISTS(SELECT 1 FROM semantic_projection_documents o \
           WHERE o.revision_id=c.revision_id AND o.producer_id=c.producer_id \
             AND o.language=c.language AND o.path=c.path AND o.pending=1) \
         ORDER BY c.language,c.path",
    )?;
    let mut rows = statement.query(params![revision, producer])?;
    let mut evidence = sem::ProducerReferenceEvidence::default();
    while let Some(row) = rows.next()? {
        let tuple = row.get(0)?;
        let document = semantic_payload::project_payload(
            db,
            revision,
            tuple,
            semantic_payload::FreshnessSource::Stored,
        )?
        .reference_evidence(true)?;
        evidence.references.extend(document.references);
        evidence.regions.extend(document.regions);
    }
    Ok(evidence)
}

#[cfg(feature = "test-support")]
impl Store {
    pub fn producer_reference_evidence_for_tests(
        &self,
        pin: IndexPin,
        producer: &str,
    ) -> Result<sem::ProducerReferenceEvidence> {
        self.native_at(pin, |db, selected| {
            selected_reference_evidence(db, &selected.key, producer)
        })
    }
}

/// An explicitly requested producer that the selected revision does not publish.
#[derive(Debug)]
pub struct ProducerNotPublished;

impl std::fmt::Display for ProducerNotPublished {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(
            "producer_unavailable: semantic producer is not published for the selected revision",
        )
    }
}

impl std::error::Error for ProducerNotPublished {}

/// The producers a read uses, by document language (#483).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProducerSelection {
    /// An explicit producer and the languages its profile covers.
    explicit: Option<(String, BTreeSet<String>)>,
    /// The per-language default, when no producer is explicit.
    defaults: DefaultProducers,
}

impl ProducerSelection {
    /// The producer of a document in `language`, if one is selected.
    pub fn producer(&self, language: &str) -> Option<&str> {
        match &self.explicit {
            Some((id, languages)) => languages.contains(language).then_some(id.as_str()),
            None => self.defaults.producer(language),
        }
    }

    /// The producer a read in `language` names: the explicit one, else the selected one.
    pub fn named(&self, language: &str) -> Option<&str> {
        match &self.explicit {
            Some((id, _)) => Some(id),
            None => self.defaults.producer(language),
        }
    }

    /// Why a document in `language` shows syntax only, or `None` when it has a producer.
    pub fn note(&self, language: &str) -> Option<String> {
        match &self.explicit {
            Some((_, languages)) => {
                (!languages.contains(language)).then(|| engine::LANGUAGE_NOTE.to_string())
            }
            None => self.defaults.note(language),
        }
    }

    /// Applies the automatic re-run labels to the default's language notes (#1255).
    pub(crate) fn relabel(&mut self, labels: &AutoRunLabels) {
        labels.relabel(&mut self.defaults);
    }

    /// The published producers that cover `language` under the default, in ID order.
    pub fn covering(&self, language: &str) -> &[String] {
        self.defaults
            .by_language
            .get(language)
            .map_or(&[], Vec::as_slice)
    }
}

/// Every published producer of the revision with the languages its profile declares.
pub(crate) fn default_producers(db: &Connection, revision_key: &str) -> Result<DefaultProducers> {
    let rows = db
        .prepare_cached(
            "SELECT p.id,l.language FROM semantic_revision_producers p
             LEFT JOIN semantic_producer_languages l ON l.id=p.id AND l.version=p.version
             WHERE p.revision_id=?1 ORDER BY p.id,l.language",
        )?
        .query_map([revision_key], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    if rows.iter().any(|(id, _)| !engine::valid_producer_id(id)) {
        return Err(SelectedIntegrity("invalid selected semantic producer ID".into()).into());
    }
    let mut defaults = DefaultProducers::from_published(rows);
    // The re-import state status and describe report, so a language whose evidence needs
    // re-import says so instead of "does not cover this language" (#1255).
    defaults.pending = super::semantic_retention::semantic_reimport_at(db, revision_key)?
        .into_iter()
        .map(|(language, reimport)| (language, reimport_note(&reimport)))
        .collect();
    Ok(defaults)
}

/// The one producer selection every read surface uses (#483). An explicit producer must
/// be published at this revision and applies to the languages it covers; another language
/// shows syntax only. Without one, each language uses its sole covering producer.
pub(crate) fn select_producers(
    db: &Connection,
    revision_key: &str,
    explicit: Option<&str>,
) -> Result<ProducerSelection> {
    let Some(id) = explicit else {
        return Ok(ProducerSelection {
            explicit: None,
            defaults: default_producers(db, revision_key)?,
        });
    };
    ensure!(
        crate::model::valid_semantic_producer_id(id),
        "invalid_argument: semanticProducerId must contain 1..512 bytes and no NUL"
    );
    let published: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM semantic_revision_producers WHERE revision_id=?1 AND id=?2)",
        params![revision_key, id],
        |row| row.get(0),
    )?;
    ensure!(published, ProducerNotPublished);
    let languages = db
        .prepare_cached(
            "SELECT l.language FROM semantic_revision_producers p JOIN semantic_producer_languages l ON l.id=p.id AND l.version=p.version WHERE p.revision_id=?1 AND p.id=?2",
        )?
        .query_map(params![revision_key, id], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<BTreeSet<_>>>()?;
    Ok(ProducerSelection {
        explicit: Some((id.to_owned(), languages)),
        defaults: DefaultProducers::default(),
    })
}

/// One measured call's selected binding.
#[derive(Debug, Clone)]
pub struct CallSemantic {
    pub projection: Option<crate::model::SemanticProjection>,
    pub historical_freshness: sem::Freshness,
    pub effective_freshness: sem::Freshness,
    pub binding: sem::CallBinding,
    pub provenance: sem::Provenance,
    /// `none` when the call graph would traverse the call; otherwise why it stops there.
    pub boundary_reason: BoundaryReason,
    /// The declared internal target of a resolved binding, located exactly in this snapshot
    /// and not stale. A `dispatch` boundary keeps its target: dispatch is not proven direct.
    pub target_id: Option<String>,
    /// The coverage tuple of the call's document.
    pub coverage: sem::Coverage,
    /// Every proof of the call's bindings: one per row of an ambiguous call.
    pub proofs: Vec<sem::Provenance>,
}

impl CallSemantic {
    pub(crate) fn fresh_direct_target(&self) -> Option<&str> {
        engine::fresh_direct_target(
            self.boundary_reason,
            self.effective_freshness,
            self.target_id.as_deref(),
        )
    }

    /// #724: a fresh binding the graph would traverse directly (`boundaryReason:"none"`)
    /// whose located target is none of `selected`. A dispatch boundary, a stale or possibly
    /// stale binding and a binding without a located target never qualify.
    pub fn bound_elsewhere(&self, selected: &[String]) -> bool {
        self.fresh_direct_target()
            .is_some_and(|target| !selected.iter().any(|own| own == target))
    }

    /// The name that the evidence uses for an external target.
    pub(super) fn external_name(&self) -> Option<&str> {
        match &self.binding.declared_target {
            Some(sem::Target::External { symbol }) => Some(&symbol.symbol),
            _ => None,
        }
    }

    /// #1982: this binding when its external name may mean a declaration of the checkout: it
    /// has no target. Whether it is current doesn't change.
    pub(crate) fn without_external(mut self) -> Self {
        self.binding.resolution = sem::Resolution::Unresolved;
        self.binding.declared_target = None;
        if self.boundary_reason == BoundaryReason::External {
            self.boundary_reason = BoundaryReason::Unresolved;
        }
        self
    }

    /// #1674: a fresh binding whose target is certain, direct or external: the call is proven
    /// to call that target. Dispatch, ambiguity and stale or possibly stale evidence are not.
    pub fn proves_target(&self) -> bool {
        self.effective_freshness == sem::Freshness::Fresh
            && matches!(
                self.boundary_reason,
                BoundaryReason::None | BoundaryReason::External
            )
    }

    /// #1674: an outgoing call whose fresh binding names its target, direct, external or a
    /// dispatch call's trait method, is a bound site; any other is unproven.
    pub fn names_target(&self) -> bool {
        self.effective_freshness == sem::Freshness::Fresh
            && matches!(
                self.boundary_reason,
                BoundaryReason::None | BoundaryReason::External | BoundaryReason::Dispatch
            )
    }
}

/// #994 (owner ruling 2026-11-26): what an incoming caller's selected binding says about the
/// selected declaration. The tests apply in this order: proven here (the #724 test with the
/// located target equal to `selected`), a declared target of `selected` without proof, any
/// other declared target, else none (no binding, or an ambiguous or unresolved one).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BindingMatch {
    BoundHere,
    PointsHere,
    PointsElsewhere,
    NoTarget,
}

/// #1946: how an unproven incoming site counts in `unprovenBindings`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnprovenBinding {
    PointsHere,
    PointsElsewhere,
    NoTarget,
    /// Its binding isn't current, or its target isn't located.
    Stale,
}

/// #2006: what the text before a listed call's name, and a binding that only names a property, say
/// of it when a constructor is selected. Every other call is `Plain`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CalledAs {
    #[default]
    Plain,
    /// It may not be a `new` call, so no binding to the constructor proves it.
    MaybeNew,
    /// A `new` call, or what may be one, of a property named `constructor`. The binding doesn't
    /// say which class the property holds.
    Property,
}

/// The declarations that one call of the selected one can be bound to.
#[derive(Clone, Copy, Debug)]
pub struct CallOf<'a> {
    /// A proved call names one of these.
    pub own: &'a [String],
    /// #2006: for a selected constructor, its class and the class's other constructors.
    pub siblings: &'a [String],
    pub site: CalledAs,
}

impl<'a> CallOf<'a> {
    #[cfg(test)]
    pub(crate) fn only(id: &'a String) -> Self {
        Self {
            own: std::slice::from_ref(id),
            siblings: &[],
            site: CalledAs::Plain,
        }
    }
}

impl BindingMatch {
    pub const ALL: [Self; 4] = [
        Self::BoundHere,
        Self::PointsHere,
        Self::PointsElsewhere,
        Self::NoTarget,
    ];

    pub fn of(bound: Option<&CallSemantic>, call: CallOf<'_>) -> Self {
        let Some(bound) = bound.filter(|_| call.site != CalledAs::Property) else {
            return Self::NoTarget;
        };
        if call.site == CalledAs::Plain
            && bound
                .fresh_direct_target()
                .is_some_and(|target| call.own.iter().any(|own| own == target))
        {
            return Self::BoundHere;
        }
        match &bound.binding.declared_target {
            Some(sem::Target::Internal { syntax_id, .. })
                if call.own.contains(syntax_id) || call.siblings.contains(syntax_id) =>
            {
                Self::PointsHere
            }
            Some(_) => Self::PointsElsewhere,
            None => Self::NoTarget,
        }
    }

    /// #1674: how a listed caller counts in an answer's completeness: a bound site (`true`),
    /// an unproven one (`false`), or neither, when its fresh binding proves another target.
    pub fn site(bound: Option<&CallSemantic>, call: CallOf<'_>) -> Option<bool> {
        match Self::of(bound, call) {
            Self::BoundHere => Some(true),
            Self::PointsElsewhere if bound.is_some_and(CallSemantic::proves_target) => None,
            _ => Some(false),
        }
    }

    /// #1946: what is known of an unproven site's binding. One that isn't current is `Stale`
    /// whatever its tag. A tag that names a declaration holds only with a dispatch boundary
    /// and a located target: the checker sees that declaration, and another body may run. A
    /// direct binding to one that `call` accepts leaves open which constructor runs, or whether
    /// one does (#2006).
    pub fn unproven(bound: Option<&CallSemantic>, call: CallOf<'_>) -> UnprovenBinding {
        let Some(binding) = bound else {
            return UnprovenBinding::NoTarget;
        };
        if binding.effective_freshness != sem::Freshness::Fresh {
            return UnprovenBinding::Stale;
        }
        let dispatches =
            binding.boundary_reason == BoundaryReason::Dispatch && binding.target_id.is_some();
        match Self::of(bound, call) {
            Self::NoTarget => UnprovenBinding::NoTarget,
            Self::PointsHere if dispatches || binding.fresh_direct_target().is_some() => {
                UnprovenBinding::PointsHere
            }
            Self::PointsElsewhere if dispatches => UnprovenBinding::PointsElsewhere,
            _ => UnprovenBinding::Stale,
        }
    }

    /// #2046: evidence that isn't current resolved this call, in a file it still matches, directly
    /// to one of `call.own`. Only an unproven site that is [`UnprovenBinding::Stale`] is one.
    /// The target's file may have changed, so this proves nothing: its ID may mean another
    /// declaration now.
    pub(crate) fn bound_before(bound: Option<&CallSemantic>, call: CallOf<'_>) -> bool {
        bound.is_some_and(|bound| {
            call.site == CalledAs::Plain
                && bound.effective_freshness == sem::Freshness::PossiblyStale
                && bound.binding.resolution == sem::Resolution::Resolved
                && matches!(
                    bound.binding.dispatch,
                    sem::Dispatch::Direct | sem::Dispatch::Constructor
                )
                && bound.binding.stale_target != Some(true)
                && matches!(&bound.binding.declared_target,
                    Some(sem::Target::Internal { syntax_id, .. }) if call.own.contains(syntax_id))
        })
    }

    /// #1972: a listed caller's group in the list: proven here, a fresh binding here that
    /// another body may answer, nothing current or no target, and a fresh binding elsewhere.
    pub fn rank(bound: Option<&CallSemantic>, call: CallOf<'_>) -> u8 {
        match Self::site(bound, call) {
            Some(true) => 0,
            Some(false) => match Self::unproven(bound, call) {
                UnprovenBinding::PointsHere => 1,
                UnprovenBinding::NoTarget | UnprovenBinding::Stale => 2,
                UnprovenBinding::PointsElsewhere => 3,
            },
            None => 3,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::BoundHere => "boundHere",
            Self::PointsHere => "pointsHere",
            Self::PointsElsewhere => "pointsElsewhere",
            Self::NoTarget => "noTarget",
        }
    }
}

/// Checks an exact target for `call_disposition`, in the file that the evidence names.
struct Locate<'a> {
    db: &'a Connection,
    selected: &'a ReadRevision,
    /// #2065: what [`native_first::endpoint_boundary`] says of a file at an older basis, by
    /// producer, language, path and basis: many calls name targets in the same files.
    endpoints: BTreeMap<EndpointKey, Option<crate::model::BoundaryReason>>,
}
type EndpointKey = (String, String, String, String);

impl GraphSource for Locate<'_> {
    fn declares(&mut self, syntax_id: &str, document: &DocumentKey) -> Result<bool> {
        v8_declares(self.db, syntax_id, document, self.selected)
    }

    fn projection_endpoint(
        &mut self,
        projection: &crate::model::SemanticProjection,
        producer: &str,
        document: &DocumentKey,
    ) -> Result<Option<crate::model::BoundaryReason>> {
        let basis = projection.semantic_basis_pin;
        let key = (
            producer.to_owned(),
            document.language.clone(),
            document.path.clone(),
            semantic_pin_key(basis),
        );
        if let Some(boundary) = self.endpoints.get(&key) {
            return Ok(*boundary);
        }
        note_read(|reads| reads.endpoints += 1);
        let boundary = native_first::endpoint_boundary(
            self.db,
            self.selected.pin,
            producer,
            &document.language,
            &document.path,
            basis,
        )?;
        self.endpoints.insert(key, boundary);
        Ok(boundary)
    }
}

/// What [`SemanticCalls`] has read on this thread (#2065 tests).
#[cfg_attr(not(feature = "test-support"), allow(dead_code))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct BindingReads {
    /// Calls read in full.
    pub calls: usize,
    /// Calls whose rows `certainly_external` read.
    pub external: usize,
    /// Files asked whether a target in them is still the one the evidence means.
    pub endpoints: usize,
}

#[cfg(feature = "test-support")]
thread_local! {
    static BINDING_READS: std::cell::Cell<BindingReads> =
        const { std::cell::Cell::new(BindingReads { calls: 0, external: 0, endpoints: 0 }) };
}

/// What this thread has read since the last call.
#[cfg(feature = "test-support")]
#[allow(dead_code)]
pub(crate) fn take_binding_reads_for_tests() -> BindingReads {
    BINDING_READS.with(std::cell::Cell::take)
}

/// Count a read for tests; nothing in production builds.
fn note_read(count: impl FnOnce(&mut BindingReads)) {
    #[cfg(feature = "test-support")]
    BINDING_READS.with(|reads| {
        let mut now = reads.get();
        count(&mut now);
        reads.set(now);
    });
    #[cfg(not(feature = "test-support"))]
    let _ = count;
}

/// Reads each document language's selected producer binding for measured calls in one
/// selected snapshot (#483).
pub(super) struct SemanticCalls<'a> {
    db: &'a Connection,
    selected: &'a ReadRevision,
    pub selection: ProducerSelection,
    tuples: BTreeMap<(String, String), Option<i64>>,
    /// #1638: per document, the selected tuple `certainly_external` may read, or `None` when
    /// it cannot select a binding there.
    external_documents: BTreeMap<(String, String), Option<std::rc::Rc<ExternalDocument<'a>>>>,
    /// #1638: documents whose selected tuple the full per-call reader has read and validated in
    /// this scan, and bases whose lookup dependencies the shortcut has validated.
    validated_documents: BTreeSet<(String, String)>,
    /// #1638: (document, basis) pairs whose proofs the full per-call reader has decoded in this
    /// scan. The shortcut decides a call only when every basis its proofs use is in here.
    validated_bases: BTreeSet<(String, String, i64)>,
    /// #2065: the document of the last call. Calls come document by document, so one is enough.
    /// Its projection also keeps what it looked up for the document's calls, so the memory grows
    /// with one document, not with the whole list.
    document: Option<CallDocument<'a>>,
    /// #2065: what [`Self::call`] said of the call that `certainly_external` read last, so that
    /// asking for that call next does not read it again.
    read: Option<(
        crate::native_records::DocumentKey,
        String,
        Option<CallSemantic>,
    )>,
    locate: Locate<'a>,
}

/// The selected evidence of a document, without what it says of single calls.
struct CallDocument<'a> {
    language: String,
    path: String,
    projection: Option<crate::model::SemanticProjection>,
    tuple: super::SemanticTuple<'a>,
}

/// #1638: every binding row of one call in a payload: the whole stored row (columns 0 to 28, as
/// `semantic_call_binding_row` reads them), then its proof: basis (29), payload hash (30),
/// evidence kind (31), derived raw proof ID (32), basis artifact hash, language and captured
/// revision (33 to 35), capture (36), raw proof record kind and fact digest (37, 38), literal
/// provenance ID (39), and whether the provenance row exists (40). The proof columns are NULL
/// when the row has no provenance or basis. The rows come in no particular order: an `ORDER BY
/// ordinal` would walk the payload's ordinal index instead of the `(payload_id, call_id)` one.
const EXTERNAL_CALL_ROWS: &str = "SELECT b.*,
        s.basis_id,pay.content_hash,p.evidence_kind,
        CASE WHEN p.derived_from_provenance_id IS NULL THEN NULL ELSE lower(hex(p.derived_from_provenance_id)) END,
        s.artifact_hash,s.language,s.captured_native_revision_id,p.capture_id,r.record_kind,r.fact_digest,
        p.provenance_id,p.ordinal IS NOT NULL
    FROM semantic_call_bindings b
    LEFT JOIN semantic_provenance p ON p.payload_id=b.payload_id AND p.ordinal=b.provenance_ordinal
    LEFT JOIN semantic_basis s ON s.payload_id=p.payload_id AND s.basis_id=p.basis_id
    LEFT JOIN semantic_payloads pay ON pay.payload_id=p.payload_id
    LEFT JOIN semantic_raw_proofs r ON r.capture_id=p.capture_id AND r.proof_id=p.derived_from_provenance_id
    WHERE b.payload_id=?1 AND b.call_id=?2";
/// #1638: what `certainly_external` reads once per document: the selected tuple's payload,
/// projected as the per-call reader projects it (freshness, provenance IDs, target scope),
/// and its producer.
struct ExternalDocument<'a> {
    payload: i64,
    projection: semantic_payload::PayloadProjection<'a>,
    producer: String,
}

impl<'a> SemanticCalls<'a> {
    pub(super) fn new(
        db: &'a Connection,
        selected: &'a ReadRevision,
        explicit: Option<&str>,
    ) -> Result<Self> {
        let selection = select_producers(db, &selected.key, explicit)?;
        Ok(Self {
            db,
            selected,
            selection,
            tuples: BTreeMap::new(),
            external_documents: BTreeMap::new(),
            validated_documents: BTreeSet::new(),
            validated_bases: BTreeSet::new(),
            document: None,
            read: None,
            locate: Locate {
                db,
                selected,
                endpoints: BTreeMap::new(),
            },
        })
    }

    /// The selected producer's coverage tuple of a document; `None` when its language has
    /// no selected producer.
    fn tuple(&mut self, language: &str, path: &str) -> Result<Option<i64>> {
        let Some(producer) = self.selection.producer(language) else {
            return Ok(None);
        };
        let key = (language.to_owned(), path.to_owned());
        if let Some(tuple) = self.tuples.get(&key) {
            return Ok(*tuple);
        }
        let projection = native_first::semantic_projection_for(
            self.db,
            self.selected.pin,
            producer,
            language,
            path,
        )?;
        if projection
            .as_ref()
            .is_some_and(|projection| projection.semantic_status.is_pending())
        {
            self.tuples.insert(key, None);
            return Ok(None);
        }
        let basis_key = projection.map_or_else(
            || self.selected.key.clone(),
            |projection| semantic_pin_key(projection.semantic_basis_pin),
        );
        let tuple: Option<i64> = self.db.prepare_cached("SELECT tuple_id FROM semantic_coverage WHERE revision_id=?1 AND producer_id=?2 AND language=?3 AND path=?4")?.query_row(params![basis_key, producer, language, path], |row| row.get(0),
        ).optional()?;
        let tuple = tuple.context(SelectedIntegrity("missing producer coverage tuple".into()))?;
        self.tuples.insert(key, Some(tuple));
        Ok(Some(tuple))
    }

    /// #1638: `true` only when [`Self::call`] would select a binding that declares an external
    /// target, so `BindingMatch::of` is `PointsElsewhere` and the call is not bound elsewhere,
    /// read with one keyed query instead of the whole per-call reader. It holds when the
    /// document's selected tuple is complete or partial and every binding row `select_binding`
    /// considers for the call (joined at this document, with a published proof) declares the
    /// same external target, with no candidates: whichever row represents the call names that
    /// target, and contradictory rows cannot occur. `false` decides nothing; ask [`Self::call`].
    ///
    /// The first call of each document is first read by [`Self::call`], which validates the
    /// document's selected tuple and that call's proofs with all of the reader's checks; the
    /// document is not used before the reader accepts it. Then every binding row of the call is
    /// decoded by the tuple reader's own decoder
    /// (`decode_semantic_call_binding`: join range, hash, kind, status and candidate IDs,
    /// resolution, declared target, candidates, dispatch, possible dispatch, provenance ID), and
    /// every proof gets the reader's checks: payload hash, evidence kind, basis language,
    /// raw-proof link and freshness row (through the same payload projection). A call whose
    /// proofs use a basis the reader has not yet decoded for this document is first read by
    /// [`Self::call`] too, so no basis is trusted before the reader accepts it. Corruption fails typed
    /// (`SelectedIntegrity`) and is never read as an omission.
    ///
    /// #1674: `Some((fresh, name))` when the call certainly names an external target, with `fresh`
    /// true only when every proof the decision used is fresh at the reading revision; such a
    /// caller is proven not to call the selected declaration. `None` otherwise.
    ///
    /// #2065: also `None` for a document read from an older basis (#620). There
    /// `SemanticProjection::effective_freshness` is never fresh, so no caller could be proven
    /// not to call the declaration, the scan takes only `fresh` answers, and reading the rows
    /// here would be for nothing.
    pub(super) fn certainly_external(
        &mut self,
        call: &crate::native_records::Call,
    ) -> Result<Option<(bool, String)>> {
        let (language, path) = (&call.document.language, &call.document.path);
        let Some(tuple) = self.tuple(language, path)? else {
            return Ok(None);
        };
        let key = (language.to_owned(), path.to_owned());
        let document = match self.external_documents.get(&key) {
            Some(document) => document.clone(),
            None => {
                let document = self.external_document(call, tuple)?.map(std::rc::Rc::new);
                self.external_documents.insert(key, document.clone());
                document
            }
        };
        let Some(document) = document else {
            return Ok(None);
        };
        // The first call of each document goes through the full per-call reader, which reads and
        // validates the document's selected tuple (producers, coverage and its roles, payload
        // context) and the call's own proofs, with every check it has, ordinals included. A
        // document the reader rejects therefore fails here, before any omission.
        let key = (language.to_owned(), path.to_owned());
        let read_by_reader = !self.validated_documents.contains(&key);
        if read_by_reader {
            self.read_ahead(call)?;
            self.validated_documents.insert(key);
        }
        note_read(|reads| reads.external += 1);
        let mut bases = BTreeSet::new();
        let db = self.db;
        let encoded = id_codec::encode_occ(&call.id)
            .context(SelectedIntegrity("invalid selected call ID".into()))?;
        let projection = &document.projection;
        let mut children = super::SemanticCallChildren::prepare(db)?;
        let mut statement = db.prepare_cached(EXTERNAL_CALL_ROWS)?;
        let mut rows = statement.query(params![document.payload, encoded])?;
        let mut target = None;
        let mut external = true;
        let mut fresh = true;
        while let Some(row) = rows.next()? {
            // The binding row, decoded by the tuple reader's own decoder: join (document,
            // revision, hash, range, kind, status, candidate IDs), resolution, declared target,
            // candidates, dispatch and possible dispatch, and the row's provenance ID.
            let stored = super::semantic_call_binding_row(row, projection)?;
            let provenance = if row.get::<_, bool>(40)? {
                projection.provenance_id_of(
                    stored.provenance,
                    row.get(39)?,
                    row.get(32)?,
                    row.get(31)?,
                )?
            } else {
                // No provenance row: the reader's own read fails typed here.
                projection.provenance_id(stored.provenance)?
            };
            let binding = super::decode_semantic_call_binding(
                stored,
                projection,
                &projection.source_set,
                &mut children,
                provenance,
            )?;
            // Its proof, as `read_semantic_tuple_with_reasons` decodes it, including the reading
            // revision's freshness for its basis.
            let basis: Option<i64> = row.get(29)?;
            let proven = basis.is_some();
            if let Some(basis) = basis {
                id_codec::decode_digest(&row.get::<_, Option<Vec<u8>>>(30)?.context(
                    SelectedIntegrity(
                        "incompatible_index: semantic payload without its content hash".into(),
                    ),
                )?)?;
                semantic_enum::<sem::EvidenceKind>(row.get(31)?)?;
                let artifact_hash: String = row.get(33)?;
                semantic_enum::<sem::Language>(row.get(34)?)?;
                let basis_revision: String = row.get(35)?;
                super::semantic_derived_from(
                    db,
                    true,
                    (row.get(36)?, row.get(32)?, row.get(37)?, row.get(38)?),
                    &super::RawProofContext {
                        language,
                        path,
                        producer_id: &document.producer,
                        source_set: &projection.source_set,
                        basis_revision: &basis_revision,
                        artifact_hash: &artifact_hash,
                    },
                )?;
                // Freshness does not decide the tag: an external target is `pointsElsewhere`
                // whatever its freshness, and never proven bound elsewhere. Only its absence is
                // corruption, as for the reader.
                let freshness = projection.freshness(basis)?;
                bases.insert(basis);
                if binding.join.anchor.document == *call.document {
                    fresh &= freshness == sem::Freshness::Fresh;
                }
            }
            // `select_binding` considers only this document's rows with a proof.
            if !(proven && binding.join.anchor.document == *call.document) {
                continue;
            }
            match binding.declared_target {
                Some(declared @ sem::Target::External { .. })
                    if binding.candidates.is_empty() && binding.possible_dispatch.is_empty() =>
                {
                    if target.get_or_insert_with(|| declared.clone()) != &declared {
                        external = false;
                    }
                }
                _ => external = false,
            }
        }
        drop(rows);
        drop(statement);
        // A proof basis the full reader has not decoded for this document yet: the reader reads
        // this call first, decoding that basis (every column, its lookup dependencies with their
        // ordinals, its freshness), so the shortcut never trusts a basis the reader has not
        // accepted. A damaged basis fails there, before any omission.
        let unread = bases.iter().any(|basis| {
            !self
                .validated_bases
                .contains(&(language.to_owned(), path.to_owned(), *basis))
        });
        if unread && !read_by_reader {
            self.read_ahead(call)?;
        }
        for basis in bases {
            self.validated_bases
                .insert((language.to_owned(), path.to_owned(), basis));
        }
        Ok(match target {
            Some(sem::Target::External { symbol }) if external => Some((fresh, symbol.symbol)),
            _ => None,
        })
    }

    /// Reads `call` with [`Self::call`] and keeps the answer for when it is asked next.
    fn read_ahead(&mut self, call: &crate::native_records::Call) -> Result<()> {
        let found = self.call(call)?;
        self.read = Some(((*call.document).clone(), call.id.clone(), found));
        Ok(())
    }

    /// A document's selected tuple, read as [`Self::call`] reads it, when that tuple can select
    /// a binding that is current: at the reading revision's own basis, selected, complete or
    /// partial, in the call's source set, with a payload.
    fn external_document(
        &self,
        call: &crate::native_records::Call,
        tuple: i64,
    ) -> Result<Option<ExternalDocument<'a>>> {
        let producer = self
            .selection
            .producer(&call.document.language)
            .expect("selected tuple producer");
        let projection = native_first::semantic_projection_for(
            self.db,
            self.selected.pin,
            producer,
            &call.document.language,
            &call.document.path,
        )?;
        if projection.is_some() {
            return Ok(None);
        }
        let basis_key = self.selected.key.clone();
        type Row = (String, String, bool, String, Option<i64>);
        let row: Option<Row> = self
            .db
            .prepare_cached("SELECT r.source_set_id,c.producer_id,c.selected,c.state,c.payload_id FROM semantic_coverage c JOIN native_revisions r ON r.id=c.revision_id WHERE c.tuple_id=?1 AND c.revision_id=?2")?.query_row(params![tuple, basis_key],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .optional()?;
        let Some((source_set, tuple_producer, selected, state, payload)) = row else {
            return Ok(None);
        };
        if source_set != call.document.source_set_id
            || !selected
            || !matches!(state.as_str(), "complete" | "partial")
        {
            return Ok(None);
        }
        native_first::context::validate_tuple(self.db, &basis_key, producer, payload)?;
        let Some(payload) = payload else {
            return Ok(None);
        };
        let projection = semantic_payload::project_payload(
            self.db,
            &basis_key,
            tuple,
            semantic_payload::FreshnessSource::Stored,
        )?;
        Ok(Some(ExternalDocument {
            payload,
            projection,
            producer: tuple_producer,
        }))
    }

    /// The selected evidence of `document`, or `None` without any.
    fn call_document(
        &mut self,
        document: &crate::native_records::DocumentKey,
    ) -> Result<Option<&CallDocument<'a>>> {
        let (language, path) = (&document.language, &document.path);
        if self
            .document
            .as_ref()
            .is_none_or(|read| (&read.language, &read.path) != (language, path))
        {
            self.document = None;
            let Some(tuple) = self.tuple(language, path)? else {
                return Ok(None);
            };
            let producer = self
                .selection
                .producer(language)
                .expect("selected tuple producer");
            let projection = native_first::semantic_projection_for(
                self.db,
                self.selected.pin,
                producer,
                language,
                path,
            )?;
            let basis_key = projection.as_ref().map_or_else(
                || self.selected.key.clone(),
                |projection| semantic_pin_key(projection.semantic_basis_pin),
            );
            self.document = Some(CallDocument {
                language: language.clone(),
                path: path.clone(),
                projection,
                tuple: super::read_semantic_document(self.db, &basis_key, tuple)?,
            });
        }
        Ok(self.document.as_ref())
    }

    /// The selected binding of one measured call, or `None` for syntax-only evidence.
    pub(super) fn call(
        &mut self,
        call: &crate::native_records::Call,
    ) -> Result<Option<CallSemantic>> {
        if let Some((document, id, found)) = self.read.take()
            && id == call.id
            && document == *call.document
        {
            return Ok(found);
        }
        note_read(|reads| reads.calls += 1);
        let db = self.db;
        let Some(document) = self.call_document(&call.document)? else {
            return Ok(None);
        };
        let encoded = id_codec::encode_occ(&call.id)
            .context(SelectedIntegrity("invalid selected call ID".into()))?;
        let facts = super::read_semantic_call(db, &document.tuple, &encoded)?;
        let projection = document.projection.clone();
        let coverage = document.tuple.coverage.clone();
        let semantic = SemanticDocument {
            projection: projection.clone(),
            coverage: coverage.clone(),
            provenance: facts
                .provenance
                .iter()
                .map(|proof| (proof.id.clone(), proof.clone()))
                .collect(),
            call_bindings: facts.call_bindings,
            declaration_bindings: vec![],
            symbols: vec![],
            type_relationships: vec![],
        };
        let disposition = engine::call_disposition(Some(&semantic), call, &mut self.locate)
            .map_err(|error| match error.downcast::<GraphIntegrity>() {
                Ok(integrity) => SelectedIntegrity(integrity.0).into(),
                Err(error) => error,
            })?;
        let Some((binding, proof)) = disposition.selected else {
            return Ok(None);
        };
        let bound: BTreeSet<&str> = semantic
            .call_bindings
            .iter()
            .filter(|b| b.call_id.as_deref() == Some(call.id.as_str()))
            .map(|b| b.provenance_id.as_str())
            .collect();
        Ok(Some(CallSemantic {
            historical_freshness: proof.freshness,
            effective_freshness: projection.as_ref().map_or(proof.freshness, |projection| {
                projection.effective_freshness(proof.freshness)
            }),
            projection,
            binding: binding.clone(),
            provenance: proof.clone(),
            boundary_reason: disposition.boundary_reason,
            target_id: disposition
                .exact_target
                .filter(|_| disposition.boundary_reason != BoundaryReason::Stale)
                .map(|(id, _)| id.clone()),
            coverage,
            proofs: facts
                .provenance
                .into_iter()
                .filter(|proof| bound.contains(proof.id.as_str()))
                .collect(),
        }))
    }

    /// The selected producer's state for one document: fresh or stale when its selected
    /// coverage tuple is complete or partial, otherwise unavailable.
    pub(super) fn document_state(&mut self, language: &str, path: &str) -> Result<SemanticState> {
        let Some(tuple) = self.tuple(language, path)? else {
            return Ok(SemanticState::Unavailable);
        };
        let (usable, stale): (bool, bool) = self.db.query_row(
            "SELECT c.selected=1 AND c.state IN ('complete','partial'),
                    EXISTS(SELECT 1 FROM semantic_coverage_freshness f WHERE f.revision_id=c.revision_id AND f.tuple_id=c.tuple_id AND f.freshness<>'fresh')
             FROM semantic_coverage c WHERE c.tuple_id=?1",
            [tuple],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        let producer = self
            .selection
            .producer(language)
            .expect("selected tuple producer");
        let projected = native_first::semantic_projection_for(
            self.db,
            self.selected.pin,
            producer,
            language,
            path,
        )?
        .is_some();
        Ok(match (usable, stale || projected) {
            (false, _) => SemanticState::Unavailable,
            (true, true) => SemanticState::Stale,
            (true, false) => SemanticState::Fresh,
        })
    }
}

/// A document that a revision reads from an older one, with the selection and state of its
/// coverage there, if it has any.
type ProjectedDocument = (crate::model::DocumentSemanticStatus, Option<(bool, String)>);

/// The documents a revision reads from an older one, by language and path.
///
/// This says of each document what [`native_first::semantic_projection_for`] says. #2065: it does
/// not ask that for each. A producer has one basis at a revision, so the answer depends only on
/// whether a document is pending and whether it has coverage there: it is asked for the first
/// document of each kind, and for every document that lacks what an answer needs.
fn document_projections(
    db: &Connection,
    pin: IndexPin,
    selection: &ProducerSelection,
) -> Result<Vec<ProjectedDocument>> {
    let key = semantic_pin_key(pin);
    let languages = db
        .prepare_cached(
            "SELECT DISTINCT language FROM revision_documents WHERE revision_id=?1 ORDER BY language",
        )?
        .query_map([&key], |row| row.get(0))?
        .collect::<rusqlite::Result<Vec<String>>>()?;
    let mut documents = Vec::new();
    for language in languages {
        let Some(producer) = selection.producer(&language) else {
            continue;
        };
        let older: bool = db
            .prepare_cached("SELECT EXISTS(SELECT 1 FROM semantic_projection_origins WHERE revision_id=?1 AND producer_id=?2)")?
            .query_row(params![key, producer], |row| row.get(0))?;
        if !older {
            continue;
        }
        let mut statement = db.prepare_cached(PROJECTED_DOCUMENTS)?;
        let mut rows = statement.query(params![key, producer, language])?;
        let mut answers = BTreeMap::new();
        while let Some(row) = rows.next()? {
            let path: String = row.get(0)?;
            let coverage = match row.get(2)? {
                Some(selected) => Some((selected, row.get(3)?)),
                None => None,
            };
            let kind = (row.get::<_, Option<bool>>(1)?, coverage.is_some());
            let lacks_context: bool = row.get(4)?;
            if lacks_context || !answers.contains_key(&kind) {
                let answer =
                    native_first::semantic_projection_for(db, pin, producer, &language, &path)?;
                answers.insert(kind, answer);
            }
            if let Some(projection) = &answers[&kind] {
                documents.push((
                    crate::model::DocumentSemanticStatus {
                        producer_id: producer.to_owned(),
                        language: language.clone(),
                        path,
                        projection: projection.clone(),
                    },
                    coverage,
                ));
            }
        }
    }
    Ok(documents)
}

/// Every document of language `?3` at revision `?1`, in path order: whether producer `?2` has it
/// pending (null without a disposition), the selection and state of its coverage at the
/// producer's older basis (null without one), and whether that coverage lacks its context.
const PROJECTED_DOCUMENTS: &str = "SELECT m.path,d.pending,c.selected,c.state,
        EXISTS(SELECT 1 FROM semantic_basis WHERE payload_id=c.payload_id)
          AND NOT EXISTS(SELECT 1 FROM semantic_projection_contexts WHERE payload_id=c.payload_id)
    FROM revision_documents m
    LEFT JOIN semantic_projection_documents d ON d.revision_id=m.revision_id
      AND d.producer_id=?2 AND d.language=m.language AND d.path=m.path
    LEFT JOIN semantic_projection_origins o ON o.revision_id=m.revision_id AND o.producer_id=?2
    LEFT JOIN semantic_coverage c ON c.revision_id=o.basis_pin
      AND c.producer_id=?2 AND c.language=m.language AND c.path=m.path
    WHERE m.revision_id=?1 AND m.language=?3 ORDER BY m.path";

#[cfg(feature = "test-support")]
thread_local! {
    static THREAD_STATUS_SEMANTIC_PROJECTIONS: std::cell::Cell<usize> =
        const { std::cell::Cell::new(0) };
}

/// How many status semantic projections the calling thread has run. A caller brackets
/// its own read with this, so background work on other threads, such as the dependency
/// catalog build, is never attributed to it (#700).
#[cfg(feature = "test-support")]
pub(crate) fn status_semantic_projections_on_thread_for_tests() -> usize {
    THREAD_STATUS_SEMANTIC_PROJECTIONS.with(std::cell::Cell::get)
}

/// Replace status's publication-time semantic counts with each language's selected producer
/// bindings (#483): internal, external and ambiguous calls, with the rest unresolved.
/// `semanticLanguages` reports every indexed language; `stats` is their combined total.
pub(super) fn status_semantics(
    db: &Connection,
    status: &mut crate::model::IndexStatus,
) -> Result<()> {
    #[cfg(feature = "test-support")]
    THREAD_STATUS_SEMANTIC_PROJECTIONS.with(|count| count.set(count.get() + 1));
    let key = semantic_pin_key(status.revision);
    let defaults = default_producers(db, &key)?;
    let reimports = super::semantic_retention::semantic_reimport_at(db, &key)?;
    status.semantic_languages.clear();
    if !defaults.published && reimports.is_empty() {
        status.semantic_producer_id = None;
        status.semantic_note = Some(engine::NO_PRODUCER_NOTE.into());
        status.stats.semantic_state = SemanticState::Unavailable;
        return Ok(());
    }
    // Measured calls of each indexed language at this revision, from the per-version counts
    // native publication stored (#1637), so the site summary partitions the same total.
    let mut languages = measured_calls(db, &key)?
        .into_iter()
        .map(|(language, calls)| {
            usize::try_from(calls)
                .map(|calls| (language, calls))
                .map_err(|_| SelectedIntegrity("invalid measured call count".into()).into())
        })
        .collect::<Result<BTreeMap<_, _>>>()?;
    for language in reimports.keys() {
        languages.entry(language.clone()).or_insert(0);
    }
    let mut selected = BTreeSet::new();
    let mut notes: Vec<String> = Vec::new();
    // Each language's site counts: head tuples, then older-basis documents (#1637).
    let mut sites: BTreeMap<String, SiteCounts> = BTreeMap::new();
    for (language, calls) in languages {
        let producer = defaults.producer(&language).map(str::to_owned);
        let reimport = reimports.get(&language).cloned();
        let mut row = crate::model::LanguageSemantic {
            documents: vec![],
            semantic_note: reimport
                .as_ref()
                .map(reimport_note)
                .or_else(|| defaults.note(&language)),
            reimport,
            language,
            semantic_producer_id: producer.clone(),
            semantic_state: SemanticState::Unavailable,
            calls,
            internal: 0,
            external: 0,
            ambiguous: 0,
            unresolved: calls,
            sites: Default::default(),
            coverage: None,
        };
        if let Some(producer) = producer {
            language_counts(db, &key, &producer, &mut row)?;
            sites.insert(
                row.language.clone(),
                language_site_counts(db, &key, &producer, &row.language)?,
            );
            selected.insert(producer);
        }
        if let Some(note) = &row.semantic_note
            && !notes.contains(note)
        {
            notes.push(note.clone());
        }
        status.semantic_languages.push(row);
    }
    let selection = select_producers(db, &key, None)?;
    for (document, _) in document_projections(db, status.revision, &selection)? {
        if let Some(language) = status
            .semantic_languages
            .iter_mut()
            .find(|row| row.language == document.language)
        {
            if document.projection.semantic_status == crate::model::SemanticStatus::OlderBasis {
                let basis = semantic_pin_key(document.projection.semantic_basis_pin);
                let usable: bool = db.query_row("SELECT selected=1 AND state IN ('complete','partial') FROM semantic_coverage WHERE revision_id=?1 AND producer_id=?2 AND language=?3 AND path=?4", params![basis,document.producer_id,document.language,document.path], |row| row.get(0))?;
                if usable {
                    language.semantic_state = SemanticState::Stale;
                }
                let counts: (i64,i64,i64) = db.query_row(
                    "SELECT count(DISTINCT CASE WHEN b.resolution='resolved' THEN b.call_id END),count(DISTINCT CASE WHEN b.resolution='external' THEN b.call_id END),count(DISTINCT CASE WHEN b.resolution='ambiguous' THEN b.call_id END) FROM semantic_coverage c JOIN semantic_call_bindings b ON b.payload_id=c.payload_id WHERE c.revision_id=?1 AND c.producer_id=?2 AND c.language=?3 AND c.path=?4 AND c.selected=1 AND c.state IN ('complete','partial')",
                    params![basis, document.producer_id, document.language, document.path],
                    |row| Ok((row.get(0)?,row.get(1)?,row.get(2)?)),
                )?;
                let count = |value| {
                    usize::try_from(value)
                        .map_err(|_| SelectedIntegrity("invalid projected semantic count".into()))
                };
                language.internal += count(counts.0)?;
                language.external += count(counts.1)?;
                language.ambiguous += count(counts.2)?;
                language.unresolved = language
                    .calls
                    .saturating_sub(language.internal + language.external + language.ambiguous);
                sites
                    .entry(language.language.clone())
                    .or_default()
                    .add(document_site_counts(
                        db,
                        &basis,
                        &document.producer_id,
                        &document.language,
                        &document.path,
                    )?)?;
            }
            language.documents.push(document);
        }
    }
    for row in &mut status.semantic_languages {
        row.sites = sites
            .get(&row.language)
            .copied()
            .unwrap_or_default()
            .summary(row.calls as u64)?;
    }
    status.catching_up |= db.query_row(
        "SELECT EXISTS(SELECT 1 FROM semantic_pending_target WHERE revision_id=?1)",
        [&key],
        |row| row.get::<_, bool>(0),
    )?;
    let rows = &status.semantic_languages;
    let stats = &mut status.stats;
    if selected.is_empty() {
        status.semantic_producer_id = None;
        status.semantic_note = Some(if notes.is_empty() {
            engine::LANGUAGE_NOTE.into()
        } else {
            notes.join("; ")
        });
        stats.semantic_state = SemanticState::Unavailable;
        return Ok(());
    }
    // A language no published producer covers is ordinary; only conflicts are noted.
    notes.retain(|note| note != engine::LANGUAGE_NOTE);
    status.semantic_note = (!notes.is_empty()).then(|| notes.join("; "));
    status.semantic_producer_id = (selected.len() == 1)
        .then(|| selected.pop_first())
        .flatten();
    let states: Vec<SemanticState> = rows.iter().map(|row| row.semantic_state).collect();
    stats.semantic_state = if states.contains(&SemanticState::Stale) {
        SemanticState::Stale
    } else if states.contains(&SemanticState::Fresh) {
        SemanticState::Fresh
    } else {
        SemanticState::Unavailable
    };
    stats.internal = rows.iter().map(|row| row.internal).sum();
    stats.external = rows.iter().map(|row| row.external).sum();
    stats.ambiguous = rows.iter().map(|row| row.ambiguous).sum();
    stats.unresolved = stats
        .calls
        .saturating_sub(stats.internal + stats.external + stats.ambiguous);
    Ok(())
}

fn reimport_note(reimport: &crate::model::SemanticReimport) -> String {
    match reimport {
        crate::model::SemanticReimport::NeedsReimport { reason } => {
            format!("semantic evidence needs re-import: {reason}")
        }
    }
}

/// The note of a language with pending semantic evidence (#1255): its state and reason.
fn pending_note(pending: &LanguagePending) -> String {
    match pending.status {
        crate::model::SemanticStatus::CatchingUp => {
            format!("semantic evidence catching up: {}", pending.reason)
        }
        _ => reimport_note(&crate::model::SemanticReimport::NeedsReimport {
            reason: pending.reason.clone(),
        }),
    }
}

/// The measured calls of each language at revision `key`, by language name: the sum of the
/// call counts native publication stored on each document version (#1637), one row per
/// document rather than one per call.
fn measured_calls(db: &Connection, key: &str) -> Result<BTreeMap<String, u64>> {
    let mut statement = db.prepare_cached(
        "SELECT r.language,total(v.call_count) FROM revision_documents r
         JOIN document_versions v ON v.vid=r.vid
         WHERE r.revision_id=?1 GROUP BY r.language ORDER BY r.language",
    )?;
    let rows = statement.query_map([key], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, f64>(1)?))
    })?;
    let mut calls = BTreeMap::new();
    for row in rows {
        let (language, total) = row?;
        calls.insert(language, stored_total(total)?);
    }
    Ok(calls)
}

/// A `total()` of stored nonnegative counts, each at most 2^53-1, as an exact count. SQLite's
/// integer `sum()` fails with a plain SQL error on overflow, which is not typed corruption, so
/// these sums use the floating `total()`: exact while it stays within 2^53-1, because every
/// partial sum of nonnegative values is at most the total. A total beyond that, or a negative
/// or fractional one, cannot come from valid counts, so it is selected-index corruption, typed
/// and rebuilt, like any other count the read rejects (#1637).
pub(super) fn stored_total(total: f64) -> Result<u64> {
    if (0.0..=MAX_SITE_COUNT as f64).contains(&total) && total.fract() == 0.0 {
        Ok(total as u64)
    } else {
        Err(SelectedIntegrity("store_unavailable: semantic count total out of range".into()).into())
    }
}

/// A payload's joined calls by outcome (#1637), as `[bound, unresolved]`: each call once,
/// bound when any of its rows names a target (resolved, external or ambiguous), as the reader
/// prefers such a row ([`engine::call_disposition`]), else unresolved. Rows that joined no
/// call count nothing.
pub(super) fn call_sites<'a>(bindings: impl IntoIterator<Item = &'a sem::CallBinding>) -> [u64; 2] {
    let mut calls: BTreeMap<&str, bool> = BTreeMap::new();
    for binding in bindings {
        if let Some(call) = &binding.call_id {
            *calls.entry(call.as_str()).or_default() |=
                binding.resolution != sem::Resolution::Unresolved;
        }
    }
    let bound = calls.values().filter(|bound| **bound).count() as u64;
    [bound, calls.len() as u64 - bound]
}

/// The stored site counts of a tuple selection (#1637): its payloads' `[bound, unresolved]`
/// calls and its partial tuples' unsupported occurrences by gap kind, in [`sem::GAP_KINDS`]
/// order. Publication stored both, so a read sums one row per document.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct SiteCounts {
    calls: [u64; 2],
    /// Producer calls (#1690), which are not measured calls.
    producer_calls: u64,
    skips: [u64; 4],
}

impl SiteCounts {
    /// Adds another selection's counts. Each combined count must stay a wire `UInt`, at most
    /// 2^53-1, like each stored total: past that, the counts are typed corruption (#1637).
    fn add(&mut self, other: SiteCounts) -> Result<()> {
        for (total, part) in self
            .calls
            .iter_mut()
            .chain([&mut self.producer_calls])
            .chain(&mut self.skips)
            .zip(
                other
                    .calls
                    .iter()
                    .chain([&other.producer_calls])
                    .chain(&other.skips),
            )
        {
            *total = total
                .checked_add(*part)
                .filter(|sum| *sum <= MAX_SITE_COUNT)
                .ok_or_else(|| {
                    SelectedIntegrity("store_unavailable: semantic site counts out of range".into())
                })?;
        }
        Ok(())
    }

    /// The language's site summary over `calls` measured calls. Stored counts that bind more
    /// calls than were measured, or any count past 2^53-1, are selected-index corruption: the
    /// read fails typed, never with numbers that do not partition the calls or fit the wire.
    fn summary(self, calls: u64) -> Result<crate::model::SiteSummary> {
        let [bound, unresolved] = self.calls;
        if calls
            .max(bound)
            .max(unresolved)
            .max(self.producer_calls)
            .max(self.skips.into_iter().max().unwrap_or(0))
            > MAX_SITE_COUNT
        {
            return Err(SelectedIntegrity(
                "store_unavailable: semantic site counts out of range".into(),
            )
            .into());
        }
        let no_evidence = bound
            .checked_add(unresolved)
            .and_then(|seen| calls.checked_sub(seen))
            .ok_or_else(|| {
                SelectedIntegrity(
                    "store_unavailable: semantic call site counts exceed the measured calls".into(),
                )
            })?;
        let [macro_invocation, attribute_item, macro_definition, other] = self.skips;
        Ok(crate::model::SiteSummary {
            bound,
            unresolved,
            no_evidence,
            producer_calls: self.producer_calls,
            opaque_skips: crate::model::GapOccurrences {
                macro_invocation,
                attribute_item,
                macro_definition,
                other,
            },
        })
    }
}

/// The largest count a site summary carries: the wire `UInt` bound, 2^53-1.
const MAX_SITE_COUNT: u64 = 9_007_199_254_740_991;

/// The site counts summed over selected complete and partial tuples; `{path}` narrows them.
const SITE_COUNTS: &str =
    "SELECT total(p.bound_calls),total(p.unresolved_calls),total(p.producer_calls),
    total(CASE WHEN c.state='partial' THEN COALESCE(rp.macro_invocation,rt.macro_invocation) END),
    total(CASE WHEN c.state='partial' THEN COALESCE(rp.attribute_item,rt.attribute_item) END),
    total(CASE WHEN c.state='partial' THEN COALESCE(rp.macro_definition,rt.macro_definition) END),
    total(CASE WHEN c.state='partial' THEN COALESCE(rp.other,rt.other) END)
    FROM semantic_coverage c LEFT JOIN semantic_payloads p ON p.payload_id=c.payload_id
    LEFT JOIN semantic_coverage_reasons rp ON rp.payload_id=c.payload_id
    LEFT JOIN semantic_coverage_reasons rt ON rt.tuple_id=c.tuple_id
    WHERE c.revision_id=?1 AND c.producer_id=?2 AND c.language=?3 AND c.selected=1
      AND c.state IN ('complete','partial')";

/// The sum of the rows of a [`SITE_COUNTS`] query, each checked before it is added.
fn read_site_counts(
    db: &Connection,
    sql: &str,
    values: impl rusqlite::Params,
) -> Result<SiteCounts> {
    let mut statement = db.prepare_cached(sql)?;
    let mut rows = statement.query(values)?;
    let mut sum = SiteCounts::default();
    while let Some(row) = rows.next()? {
        let mut counts = [0_u64; 7];
        for (at, count) in counts.iter_mut().enumerate() {
            *count = stored_total(row.get(at)?)?;
        }
        sum.add(SiteCounts {
            calls: [counts[0], counts[1]],
            producer_calls: counts[2],
            skips: [counts[3], counts[4], counts[5], counts[6]],
        })?;
    }
    Ok(sum)
}

/// A language's site counts over the selected tuples at revision `key`: one row per
/// document of the language, read through the tuple key's language range.
fn language_site_counts(
    db: &Connection,
    key: &str,
    producer: &str,
    language: &str,
) -> Result<SiteCounts> {
    read_site_counts(db, SITE_COUNTS, params![key, producer, language])
}

/// One document's site counts at revision `key`, a point lookup on the tuple key: an
/// older-basis document (#620) reads its basis tuple this way.
fn document_site_counts(
    db: &Connection,
    key: &str,
    producer: &str,
    language: &str,
    path: &str,
) -> Result<SiteCounts> {
    read_site_counts(
        db,
        &format!("{SITE_COUNTS} AND c.path=?4"),
        params![key, producer, language, path],
    )
}

/// Narrows [`SITE_COUNTS`] to the documents that revision `?4` reads as they are at `?1`, one row
/// each. The order is that of the tuple key, so SQLite does not sort.
const INHERITED_BY_DOCUMENT: &str = "AND EXISTS(SELECT 1 FROM revision_documents m
      JOIN semantic_projection_documents d ON d.revision_id=m.revision_id
        AND d.language=m.language AND d.path=m.path
      WHERE m.revision_id=?4 AND m.language=c.language AND m.path=c.path
        AND d.producer_id=c.producer_id AND d.pending=0)
    GROUP BY c.path";

/// The site counts of all documents of a language that revision `key` reads as they are at its
/// older `basis`: the sum of their [`document_site_counts`] there (#2065). One row per document,
/// so that an invalid count fails even when another document's would make up for it.
fn inherited_site_counts(
    db: &Connection,
    basis: &str,
    key: &str,
    producer: &str,
    language: &str,
) -> Result<SiteCounts> {
    read_site_counts(
        db,
        &format!("{SITE_COUNTS} {INHERITED_BY_DOCUMENT}"),
        params![basis, producer, language, key],
    )
}

/// One language's selected bindings and state under its producer.
fn language_counts(
    db: &Connection,
    key: &str,
    producer: &str,
    row: &mut crate::model::LanguageSemantic,
) -> Result<()> {
    // Rows of one ambiguous call share its call ID; each call counts once.
    let mut statement = db.prepare_cached(
        "SELECT CASE WHEN b.resolution='resolved' AND b.declared_kind='internal' THEN 0
                     WHEN b.resolution='external' OR b.declared_kind='external' THEN 1
                     WHEN b.resolution='ambiguous' THEN 2 ELSE 3 END AS kind,
                count(DISTINCT b.call_id)
         FROM semantic_coverage c JOIN semantic_call_bindings b ON b.payload_id=c.payload_id
         WHERE c.revision_id=?1 AND c.producer_id=?2 AND c.language=?3 AND c.selected=1
           AND c.state IN ('complete','partial') AND b.call_id IS NOT NULL
         GROUP BY kind",
    )?;
    let mut counts = [0_usize; 4];
    for result in statement.query_map(params![key, producer, row.language], |row| {
        Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?))
    })? {
        let (kind, count) = result?;
        counts[kind as usize] = count as usize;
    }
    let (usable, stale): (bool, bool) = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM semantic_coverage WHERE revision_id=?1 AND producer_id=?2 AND language=?3 AND selected=1 AND state IN ('complete','partial')),
                EXISTS(SELECT 1 FROM semantic_coverage c JOIN semantic_coverage_freshness f ON f.revision_id=c.revision_id AND f.tuple_id=c.tuple_id
                       WHERE c.revision_id=?1 AND c.producer_id=?2 AND c.language=?3 AND c.selected=1
                         AND c.state IN ('complete','partial') AND f.freshness<>'fresh')",
        params![key, producer, row.language],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    row.semantic_state = match (usable, stale) {
        (false, _) => SemanticState::Unavailable,
        (true, true) => SemanticState::Stale,
        (true, false) => SemanticState::Fresh,
    };
    row.internal = counts[0];
    row.external = counts[1];
    row.ambiguous = counts[2];
    row.unresolved = row.calls.saturating_sub(counts[0] + counts[1] + counts[2]);
    row.coverage = Some(coverage_summary(db, key, producer, &row.language)?);
    Ok(())
}

/// One language's coverage tuples under `producer` at revision `key`, by state, with the
/// import-time reasons of its partial tuples (#520).
pub(super) fn coverage_summary(
    db: &Connection,
    key: &str,
    producer: &str,
    language: &str,
) -> Result<crate::model::SemanticCoverageSummary> {
    use crate::model::{GapOccurrences, PartialReasons, SemanticCoverageSummary};
    let mut summary = SemanticCoverageSummary::default();
    let mut statement = db.prepare_cached(
        "SELECT c.state, count(*), count(COALESCE(rp.rowid,rt.rowid)),
                coalesce(sum(COALESCE(rp.macro_invocation,rt.macro_invocation)+COALESCE(rp.attribute_item,rt.attribute_item)+COALESCE(rp.macro_definition,rt.macro_definition)+COALESCE(rp.other,rt.other)>0),0),
                coalesce(sum(COALESCE(rp.macro_invocation,rt.macro_invocation)+COALESCE(rp.attribute_item,rt.attribute_item)+COALESCE(rp.macro_definition,rt.macro_definition)+COALESCE(rp.other,rt.other)>0
                             AND COALESCE(rp.capped,rt.capped)=0 AND COALESCE(rp.omitted,rt.omitted)=0 AND COALESCE(rp.captured_diagnostics,rt.captured_diagnostics)=0),0),
                coalesce(sum(COALESCE(rp.capped,rt.capped)),0), coalesce(sum(COALESCE(rp.omitted,rt.omitted)),0),
                coalesce(sum(COALESCE(rp.captured_diagnostics,rt.captured_diagnostics)),0),
                total(COALESCE(rp.macro_invocation,rt.macro_invocation)), total(COALESCE(rp.attribute_item,rt.attribute_item)),
                total(COALESCE(rp.macro_definition,rt.macro_definition)), total(COALESCE(rp.other,rt.other)),
                coalesce(sum(c.diagnostic='excluded_failed_by_producer'),0),
                coalesce(sum(c.diagnostic='unmeasurable_source_anchor'),0),
                coalesce(sum(c.diagnostic LIKE 'selected raw capture unavailable:%'),0)
         FROM semantic_coverage c LEFT JOIN semantic_coverage_reasons rp ON rp.payload_id=c.payload_id
         LEFT JOIN semantic_coverage_reasons rt ON rt.tuple_id=c.tuple_id
         WHERE c.revision_id=?1 AND c.producer_id=?2 AND c.language=?3
         GROUP BY c.state",
    )?;
    let mut rows = statement.query(params![key, producer, language])?;
    while let Some(row) = rows.next()? {
        let state: String = row.get(0)?;
        let count = row.get::<_, i64>(1)? as usize;
        match state.as_str() {
            "complete" => summary.complete += count,
            "failed" => {
                summary.failed += count;
                let documents =
                    |index| -> rusqlite::Result<usize> { Ok(row.get::<_, i64>(index)? as usize) };
                summary.failed_reasons.not_in_output += documents(12)?;
                summary.failed_reasons.unmeasurable_anchor += documents(13)?;
                summary.failed_reasons.capture_unavailable += documents(14)?;
            }
            "partial" => {
                let documents =
                    |index| -> rusqlite::Result<usize> { Ok(row.get::<_, i64>(index)? as usize) };
                // Floating totals, checked exact, so an overflowing sum is typed (#1637).
                let occurrences =
                    |index| -> Result<u64> { stored_total(row.get::<_, f64>(index)?) };
                summary.partial += count;
                summary.partial_reasons = PartialReasons {
                    native_gaps: documents(3)?,
                    native_gaps_only: documents(4)?,
                    capped: documents(5)?,
                    omitted: documents(6)?,
                    captured_diagnostics: documents(7)?,
                    unrecorded: count - documents(2)?,
                    unsupported_occurrences: GapOccurrences {
                        macro_invocation: occurrences(8)?,
                        attribute_item: occurrences(9)?,
                        macro_definition: occurrences(10)?,
                        other: occurrences(11)?,
                    },
                };
            }
            _ => summary.unselected += count,
        }
    }
    summary.summary = summary.describe();
    Ok(summary)
}

/// A CLI query's traversal: its nodes, calls, regions and selected bindings.
pub(crate) struct ViewWalk {
    pub nodes: Vec<crate::model::Symbol>,
    pub calls: Vec<crate::model::CallSite>,
    pub regions: Vec<crate::model::ControlRegion>,
    pub truncated: bool,
    pub omitted_nodes: usize,
    pub semantic: crate::model::ViewSemantic,
}

/// Walk a CLI query from its seed (#467, #483). The seed's measured calls are always
/// returned. Below the query depth, a call whose selected binding the call graph would
/// traverse (`boundaryReason: none`) adds its exact target as a node, whose own calls are
/// inspected while the depth allows. Each document uses its language's selected producer.
pub(crate) fn view_walk(
    store: &Store,
    db: &Connection,
    selected: &ReadRevision,
    query: &crate::model::ViewQuery,
    seed_document: SelectedDocument,
    seed: crate::model::Symbol,
    labels: &AutoRunLabels,
) -> Result<ViewWalk> {
    let mut reader = SemanticCalls::new(db, selected, query.semantic_producer_id.as_deref())?;
    reader.selection.relabel(labels);
    let seed_language = seed_document.file.language.clone();
    let mut semantic = crate::model::ViewSemantic {
        producer_id: reader.selection.named(&seed_language).map(str::to_owned),
        note: reader.selection.note(&seed_language),
        bindings: vec![],
        documents: vec![],
    };
    let excluded = |path: &str| query.exclude_paths.iter().any(|p| path.starts_with(p));
    let mut documents = BTreeMap::from([(seed.path.clone(), seed_document)]);
    let mut nodes = vec![seed];
    let mut calls = Vec::new();
    let mut region_ids: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut truncated = false;
    let mut omitted_nodes = 0;
    let mut level = vec![0_usize];
    let mut depth = 0;
    while !level.is_empty() && !truncated {
        let mut next = Vec::new();
        for index in level {
            let node = nodes[index].clone();
            let language = documents[&node.path].file.language.clone();
            let bound = reader.selection.producer(&language).is_some();
            if excluded(&node.path) {
                continue;
            }
            // A call's owner belongs to the node's document. Sort its calls, then take the
            // remaining budget before filtering excluded paths.
            let mut ordered: Vec<crate::model::CallSite> = documents[&node.path]
                .graph_calls
                .iter()
                .filter(|call| call.caller == node.id)
                .cloned()
                .collect();
            ordered.sort_by(crate::model::compare_reader_calls);
            let native: BTreeMap<String, crate::native_records::Call> = if bound {
                let scope = v8_owner_scope_for(db, &node.id, selected)?.ok_or_else(|| {
                    SelectedIntegrity("incompatible_index: selected view node missing".into())
                })?;
                read_native_calls_v8(db, &scope, Some(&node.id))?
                    .into_iter()
                    .map(|call| (call.id.clone(), call))
                    .collect()
            } else {
                BTreeMap::new()
            };
            let remaining = query.max_calls.saturating_sub(calls.len());
            for mut call in ordered.into_iter().take(remaining + 1) {
                if excluded(&call.path) {
                    continue;
                }
                if calls.len() >= query.max_calls {
                    truncated = true;
                    break;
                }
                region_ids
                    .entry(call.path.clone())
                    .or_default()
                    .extend(call.regions.iter().cloned());
                if bound {
                    let measured = native
                        .get(&call.id)
                        .ok_or_else(|| SelectedIntegrity("selected view call missing".into()))?;
                    if let Some(binding) = reader.call(measured)? {
                        call.provenance.projection = binding.projection.clone();
                        call.provenance.semantic = match binding.effective_freshness {
                            sem::Freshness::Fresh => SemanticState::Fresh,
                            _ => SemanticState::Stale,
                        };
                        if depth < query.depth
                            && binding.boundary_reason == BoundaryReason::None
                            && let Some(target) = &binding.target_id
                            && !nodes.iter().any(|n| &n.id == target)
                        {
                            match add_view_node(store, db, selected, &mut documents, target)? {
                                Some(symbol) if excluded(&symbol.path) => {}
                                Some(_) if nodes.len() >= query.max_nodes => omitted_nodes += 1,
                                Some(symbol) => {
                                    next.push(nodes.len());
                                    nodes.push(symbol);
                                }
                                None => {}
                            }
                        }
                        semantic.bindings.push(crate::model::ViewCallBinding {
                            projection: binding.projection,
                            historical_freshness: Some(binding.historical_freshness),
                            call_id: call.id.clone(),
                            boundary_reason: binding.boundary_reason,
                            target_id: binding.target_id,
                            freshness: binding.effective_freshness,
                            binding: binding.binding,
                        });
                    }
                }
                calls.push(call);
            }
            if truncated {
                break;
            }
        }
        depth += 1;
        // Calls of nodes past the seed are inspected only while the depth allows.
        level = if depth < query.depth { next } else { vec![] };
    }
    // Each node's state is its document language's selected producer's.
    for node in &mut nodes {
        let language = &documents[&node.path].file.language;
        if reader.selection.producer(language).is_some() {
            node.provenance.semantic = reader.document_state(language, &node.path)?;
            let producer = reader
                .selection
                .producer(language)
                .expect("selected producer");
            node.provenance.projection = native_first::semantic_projection_for(
                db,
                selected.pin,
                producer,
                language,
                &node.path,
            )?;
        }
    }
    let mut regions = BTreeMap::new();
    for (path, mut ids) in region_ids {
        let document = &documents[&path];
        while let Some(id) = ids.pop_first() {
            if regions.contains_key(&id) {
                continue;
            }
            let region = document
                .graph_regions
                .iter()
                .find(|region| region.id == id)
                .cloned();
            if let Some(region) = region {
                if let Some(parent) = &region.parent {
                    ids.insert(parent.clone());
                }
                regions.insert(id, region);
            }
        }
    }
    for (path, document) in &documents {
        let language = &document.file.language;
        let Some(producer) = reader.selection.producer(language) else {
            continue;
        };
        if let Some(projection) =
            native_first::semantic_projection_for(db, selected.pin, producer, language, path)?
        {
            semantic
                .documents
                .push(crate::model::DocumentSemanticStatus {
                    producer_id: producer.to_owned(),
                    language: language.clone(),
                    path: path.clone(),
                    projection,
                });
        }
    }
    Ok(ViewWalk {
        nodes,
        calls,
        regions: regions.into_values().collect(),
        truncated,
        omitted_nodes,
        semantic,
    })
}

/// The symbol of an exact binding target, reading its document once.
fn add_view_node(
    store: &Store,
    db: &Connection,
    selected: &ReadRevision,
    documents: &mut BTreeMap<String, SelectedDocument>,
    target: &str,
) -> Result<Option<crate::model::Symbol>> {
    let Some(scope) = v8_owner_scope_for(db, target, selected)? else {
        return Ok(None);
    };
    let path = scope.key.path;
    if !documents.contains_key(&path) {
        let document = store.selected_graph_document_for(db, &path, selected)?;
        documents.insert(path.clone(), document);
    }
    Ok(documents[&path]
        .nodes
        .iter()
        .find(|symbol| symbol.id == target)
        .cloned())
}

/// The selected producer's state of every symbol in one document (methods API).
pub(super) fn mark_document_symbols(
    db: &Connection,
    selected: &ReadRevision,
    language: &str,
    path: &str,
    symbols: &mut [crate::model::Symbol],
) -> Result<()> {
    let mut reader = SemanticCalls::new(db, selected, None)?;
    let state = reader.document_state(language, path)?;
    let projection = reader
        .selection
        .producer(language)
        .map(|producer| {
            native_first::semantic_projection_for(db, selected.pin, producer, language, path)
        })
        .transpose()?
        .flatten();
    for symbol in symbols {
        symbol.provenance.semantic = state;
        symbol.provenance.projection = projection.clone();
    }
    Ok(())
}

/// The selected bindings of MCP call items, aligned with the calls (#467).
pub struct McpSemantic {
    pub documents: Vec<crate::model::DocumentSemanticStatus>,
    pub producer_id: Option<String>,
    /// Why calls are syntax only: each distinct reason of a returned language without a
    /// producer (#483).
    pub note: Option<String>,
    pub calls: Vec<Option<CallSemantic>>,
}

impl McpSemantic {
    /// Syntax-only evidence for `calls` calls, with the reason.
    pub fn syntax_only(note: &str, calls: usize) -> Self {
        Self {
            documents: vec![],
            producer_id: None,
            note: Some(note.to_owned()),
            calls: (0..calls).map(|_| None).collect(),
        }
    }

    /// The selected binding of the call at `index`, if any.
    pub fn call(&self, index: usize) -> Option<&CallSemantic> {
        self.calls.get(index).and_then(Option::as_ref)
    }
}

/// Why a language's answers wait on semantic evidence (#660): the status an agent should
/// show and the reason behind it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LanguagePending {
    pub status: crate::model::SemanticStatus,
    pub reason: String,
}

/// Runtime labels for languages whose producer has an automatic re-run in flight or failed
/// (#660), keyed by language. Plain data: only the label comes from runtime state, never
/// evidence, coverage or freshness.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AutoRunLabels {
    /// Languages of every producer whose automatic re-run is scheduled or running.
    pub catching_up: std::collections::BTreeSet<String>,
    /// Languages of every producer whose last automatic re-run failed, with the reason.
    pub failed: BTreeMap<String, String>,
}

impl AutoRunLabels {
    /// Applies the labels to the language notes of `defaults` (#1255), by the same rules as
    /// describe's pending state: a catching-up language says so, and a failed one needs
    /// re-import with the failure as its reason.
    pub(crate) fn relabel(&self, defaults: &mut DefaultProducers) {
        let languages: BTreeSet<&String> =
            self.catching_up.iter().chain(self.failed.keys()).collect();
        for language in languages {
            if let Some(pending) = apply_auto_run_labels(language, &mut [], &mut None, self) {
                defaults
                    .pending
                    .insert(language.clone(), pending_note(&pending));
            }
        }
    }
}

/// The reason shown for a language whose producer re-run is scheduled or running, and the
/// `autoRun.reason` of a scheduled producer (#660): one string for both.
pub(crate) const RERUN_SCHEDULED: &str = "producer re-run scheduled";

/// Rules 1 and 2 of the pending label: a catching-up language relabels its `NeedsReimport`
/// documents `CatchingUp`; a failed one carries the failure as its re-import reason. Counts,
/// freshness and producer never change. Returns the label when a rule matched.
fn apply_auto_run_labels(
    language: &str,
    documents: &mut [crate::model::DocumentSemanticStatus],
    reimport: &mut Option<crate::model::SemanticReimport>,
    labels: &AutoRunLabels,
) -> Option<LanguagePending> {
    use crate::model::{SemanticReimport, SemanticStatus};
    if labels.catching_up.contains(language) {
        for document in documents {
            if document.projection.semantic_status == SemanticStatus::NeedsReimport {
                document.projection.semantic_status = SemanticStatus::CatchingUp;
            }
        }
        return Some(LanguagePending {
            status: SemanticStatus::CatchingUp,
            reason: RERUN_SCHEDULED.to_owned(),
        });
    }
    let reason = labels.failed.get(language)?;
    *reimport = Some(SemanticReimport::NeedsReimport {
        reason: reason.clone(),
    });
    Some(LanguagePending {
        status: SemanticStatus::NeedsReimport,
        reason: reason.clone(),
    })
}

/// Applies the automatic re-run labels to a CLI status's committed projection (#660), after
/// the cached status returns. A language without a row is not added.
pub fn relabel_status(status: &mut crate::model::IndexStatus, labels: &AutoRunLabels) {
    for row in &mut status.semantic_languages {
        apply_auto_run_labels(&row.language, &mut row.documents, &mut row.reimport, labels);
    }
}

/// The pending state of one language: its re-import reason, else `re-import required`
/// when a document needs re-import, else `re-import pending` when one is catching up.
fn language_pending(tier: &LanguageTier) -> Option<LanguagePending> {
    use crate::model::{SemanticReimport, SemanticStatus};
    let (status, reason) = if let Some(SemanticReimport::NeedsReimport { reason }) = &tier.reimport
    {
        (SemanticStatus::NeedsReimport, reason.clone())
    } else if tier
        .documents
        .iter()
        .any(|d| d.projection.semantic_status == SemanticStatus::NeedsReimport)
    {
        (
            SemanticStatus::NeedsReimport,
            "re-import required".to_owned(),
        )
    } else if tier
        .documents
        .iter()
        .any(|d| d.projection.semantic_status == SemanticStatus::CatchingUp)
    {
        (SemanticStatus::CatchingUp, "re-import pending".to_owned())
    } else {
        return None;
    };
    Some(LanguagePending { status, reason })
}

/// One language's selected imported evidence at the admitted head (#528): its default
/// producer (#483), that producer's coverage tuple counts and its worst proof freshness.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LanguageTier {
    pub documents: Vec<crate::model::DocumentSemanticStatus>,
    pub producer_id: Option<String>,
    /// Retained input still awaiting validated publication, independent of proof freshness.
    pub reimport: Option<crate::model::SemanticReimport>,
    /// Why the language shows syntax only, when no producer is selected.
    pub note: Option<String>,
    /// Tuple counts `[selected, complete, partial, failed, unselected]`, as native ones.
    pub counts: [u64; 5],
    /// `fresh`, `possiblyStale` or `stale` over the usable tuples' proofs, else `unavailable`.
    pub freshness: &'static str,
    /// Why the producer's partial tuples are partial (#520), when any is.
    pub partial_reasons: Option<crate::model::SemanticCoverageSummary>,
    /// Set when the language has pending semantic evidence, from committed data only.
    pub pending: Option<LanguagePending>,
    /// Why the selected batch is not the resident rust-analyzer server's, when it was meant to
    /// be: calls written by macros may be missing (#1840).
    pub resident_fallback: Option<crate::batch_descriptor::ResidentFallback>,
    /// The language's measured calls by selected semantic evidence (#1637).
    pub sites: crate::model::SiteSummary,
}

impl LanguageTier {
    /// Semantic evidence is selected, fresh and covers at least one document (complete or
    /// partial). Partial coverage stays visible in `counts`; it does not demote the tier.
    pub fn semantic(&self) -> bool {
        self.producer_id.is_some()
            && self.freshness == "fresh"
            && self.counts[1] + self.counts[2] > 0
    }
}

/// One failed or partial semantic document of a language's selected producer (#780).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoverageDocument {
    pub language: &'static str,
    pub path: String,
    /// Failed, else partial.
    pub failed: bool,
    /// Typed reason codes: one for a failed tuple, one or more for a partial one.
    pub reasons: Vec<&'static str>,
}

/// The reason code of a failed tuple, from its stored diagnostic (the buckets of the #520
/// summary).
pub(crate) fn failed_reason(diagnostic: Option<&str>) -> &'static str {
    match diagnostic {
        Some("excluded_failed_by_producer") => "notInProducerOutput",
        Some("unmeasurable_source_anchor") => "unmeasurableSourceAnchor",
        Some(text) if text.starts_with(native_first::UNAVAILABLE_DIAGNOSTIC) => {
            "rawCaptureUnavailable"
        }
        _ => "other",
    }
}

/// The reason codes of a partial tuple, named as the #520 `partialReasons` counts, from its
/// recorded reasons `[nativeGaps, capped, omitted, capturedDiagnostics]`; `unrecorded` when
/// the import recorded none.
pub(crate) fn partial_reasons(reasons: [Option<bool>; 4]) -> Vec<&'static str> {
    let named: Vec<&'static str> = ["nativeGaps", "capped", "omitted", "capturedDiagnostics"]
        .into_iter()
        .zip(reasons)
        .filter_map(|(name, set)| set.unwrap_or(false).then_some(name))
        .collect();
    if named.is_empty() {
        vec!["unrecorded"]
    } else {
        named
    }
}

/// What the descriptor of `producer`'s selected batch records about a fallback (#1840).
fn resident_fallback(
    db: &Connection,
    key: &str,
    producer: &str,
) -> Result<Option<crate::batch_descriptor::ResidentFallback>> {
    #[derive(serde::Deserialize)]
    struct Recorded {
        generation: Option<Generation>,
    }
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Generation {
        resident_fallback: Option<crate::batch_descriptor::ResidentFallback>,
    }
    let descriptor: Option<Vec<u8>> = db
        .prepare_cached(
            "SELECT b.descriptor_bytes
             FROM semantic_revision_raw_selections s
             JOIN semantic_raw_batches b ON b.batch_id=s.batch_id
             WHERE s.revision_id=?1 AND s.producer_id=?2",
        )?
        .query_row(params![key, producer], |row| row.get(0))
        .optional()?;
    let Some(descriptor) = descriptor else {
        return Ok(None);
    };
    let recorded: Recorded = serde_json::from_slice(&descriptor).map_err(|_| {
        SelectedIntegrity("store_unavailable: invalid selected semantic batch descriptor".into())
    })?;
    Ok(recorded
        .generation
        .and_then(|generation| generation.resident_fallback))
}

/// The five MCP languages in #22 order.
pub const MCP_LANGUAGES: [&str; 5] = crate::semantic_records::LANGUAGE_ORDER;

impl EvidenceResponse {
    /// Advisory work status from the admitted pin, not a publication eligibility proof.
    pub(crate) fn semantic_catching_up(&self) -> Result<bool> {
        let selected = self.selected(None)?;
        Ok(self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM semantic_pending_target WHERE revision_id=?1)",
            [&selected.key],
            |row| row.get(0),
        )?)
    }

    /// Each MCP language's selected semantic evidence at the admitted head, in #22 order
    /// (#528). Uses the per-language default producer, as status and the call tools do.
    pub fn mcp_language_tiers(&self) -> Result<[LanguageTier; 5]> {
        let selected = self.selected(None)?;
        let mut defaults = default_producers(&self.db, &selected.key)?;
        self.auto_run.relabel(&mut defaults);
        let reimports = super::semantic_retention::semantic_reimport_at(&self.db, &selected.key)?;
        let calls = measured_calls(&self.db, &selected.key)?;
        let mut tiers: [LanguageTier; 5] = Default::default();
        // Site counts per language, head tuples then older-basis documents (#1637).
        let mut sites = [SiteCounts::default(); 5];
        for ((tier, language), sites) in tiers.iter_mut().zip(MCP_LANGUAGES).zip(&mut sites) {
            tier.freshness = "unavailable";
            tier.reimport = reimports.get(language).cloned();
            // The call tools' note (#1255); a selected producer's language keeps its reason.
            tier.note = defaults
                .note(language)
                .or_else(|| tier.reimport.as_ref().map(reimport_note));
            let Some(producer) = defaults.producer(language) else {
                continue;
            };
            tier.producer_id = Some(producer.to_owned());
            tier.resident_fallback = resident_fallback(&self.db, &selected.key, producer)?;
            // Closed enums decode strictly: a malformed stored value is typed corruption,
            // never healthy availability (#528 review).
            let corrupt = |what: &str| -> anyhow::Error {
                SelectedIntegrity(format!(
                    "store_unavailable: invalid selected semantic {what}"
                ))
                .into()
            };
            let mut statement = self.db.prepare_cached(
                "SELECT selected,state,count(*) FROM semantic_coverage
                 WHERE revision_id=?1 AND producer_id=?2 AND language=?3 GROUP BY selected,state",
            )?;
            for row in statement.query_map(params![selected.key, producer, language], |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, i64>(2)?,
                ))
            })? {
                let (chosen, state, count) = row?;
                let count = u64::try_from(count).map_err(|_| corrupt("coverage count"))?;
                if !matches!(chosen, 0 | 1)
                    || !matches!(
                        state.as_str(),
                        "notRequested"
                            | "omitted"
                            | "unsupported"
                            | "failed"
                            | "partial"
                            | "complete"
                    )
                {
                    return Err(corrupt("coverage state"));
                }
                // Unselected tuples, and selected ones not requested or unsupported, count as
                // unselected, as native `scopeCoverage` does.
                let bucket = match (chosen, state.as_str()) {
                    (1, "complete") => Some(1),
                    (1, "partial") => Some(2),
                    (1, "failed") => Some(3),
                    _ => None,
                };
                match bucket {
                    Some(bucket) => {
                        tier.counts[0] += count;
                        tier.counts[bucket] += count;
                    }
                    None => tier.counts[4] += count,
                }
            }
            if tier.counts[2] > 0 {
                tier.partial_reasons = Some(coverage_summary(
                    &self.db,
                    &selected.key,
                    producer,
                    language,
                )?);
            }
            *sites = language_site_counts(&self.db, &selected.key, producer, language)?;
            if tier.counts[1] + tier.counts[2] == 0 {
                continue;
            }
            // Publication derives a proof's freshness from its document and that document's
            // captured basis only, so every proof of one tuple shares it: one proof per
            // tuple is exact for what Trellis published (#261), and avoids scanning the
            // hundreds of thousands of proofs a language can hold on every read. A tuple
            // without proofs (an empty fact set) is valid and adds nothing; a proof without
            // its required freshness row is corruption.
            let mut statement = self.db.prepare_cached(
                "SELECT (SELECT COALESCE(f.freshness,'missing') FROM semantic_provenance p
                         LEFT JOIN semantic_coverage_freshness f
                           ON f.revision_id=c.revision_id AND f.tuple_id=c.tuple_id AND f.basis_id=p.basis_id
                         WHERE p.payload_id=c.payload_id
                         ORDER BY p.ordinal LIMIT 1)
                 FROM semantic_coverage c
                 WHERE c.revision_id=?1 AND c.producer_id=?2 AND c.language=?3 AND c.selected=1
                   AND c.state IN ('complete','partial')",
            )?;
            let mut worst = 0;
            for freshness in statement
                .query_map(params![selected.key, producer, language], |row| {
                    row.get::<_, Option<String>>(0)
                })?
            {
                worst = worst.max(match freshness?.as_deref() {
                    None | Some("fresh") => 0,
                    Some("possiblyStale") => 1,
                    Some("stale") => 2,
                    Some(_) => return Err(corrupt("proof freshness")),
                });
            }
            tier.freshness = match worst {
                2 => "stale",
                1 => "possiblyStale",
                _ => "fresh",
            };
        }
        let selection = select_producers(&self.db, &selected.key, None)?;
        // The older basis of each language that has one, for its site counts below.
        let mut bases: [Option<(String, String)>; 5] = Default::default();
        for (document, coverage) in document_projections(&self.db, selected.pin, &selection)? {
            if let Some(at) = crate::semantic_records::language_order(&document.language) {
                if document.projection.semantic_status == crate::model::SemanticStatus::OlderBasis {
                    let (selected, state) = coverage
                        .context(SelectedIntegrity("missing projected coverage tuple".into()))?;
                    let bucket = match (selected, state.as_str()) {
                        (true, "complete") => Some(1),
                        (true, "partial") => Some(2),
                        (true, "failed") => Some(3),
                        _ => None,
                    };
                    if let Some(bucket) = bucket {
                        tiers[at].counts[0] += 1;
                        tiers[at].counts[bucket] += 1;
                    } else {
                        tiers[at].counts[4] += 1;
                    }
                    if tiers[at].freshness != "stale" {
                        tiers[at].freshness = "possiblyStale";
                    }
                    bases[at].get_or_insert_with(|| {
                        (
                            semantic_pin_key(document.projection.semantic_basis_pin),
                            document.producer_id.clone(),
                        )
                    });
                }
                tiers[at].documents.push(document);
            }
        }
        for ((basis, language), sites) in bases.iter().zip(MCP_LANGUAGES).zip(&mut sites) {
            if let Some((basis, producer)) = basis {
                sites.add(inherited_site_counts(
                    &self.db,
                    basis,
                    &selected.key,
                    producer,
                    language,
                )?)?;
            }
        }
        for ((tier, language), sites) in tiers.iter_mut().zip(MCP_LANGUAGES).zip(sites) {
            tier.sites = sites.summary(calls.get(language).copied().unwrap_or(0))?;
            tier.pending = apply_auto_run_labels(
                language,
                &mut tier.documents,
                &mut tier.reimport,
                &self.auto_run,
            )
            .or_else(|| language_pending(tier));
        }
        Ok(tiers)
    }

    /// The documents behind each language's `semantic.coverage.failed` and `partial` counts
    /// (#780): the selected failed or partial tuples of the language's default producer at
    /// the admitted head, plus older-basis projected documents (#620) whose basis tuple is
    /// failed or partial, as `tiers` counts them. Sorted by #22 language order, failed
    /// before partial, then path bytes. `language` keeps one language.
    pub fn mcp_coverage_documents(
        &self,
        tiers: &[LanguageTier; 5],
        language: Option<&str>,
    ) -> Result<Vec<CoverageDocument>> {
        let selected = self.selected(None)?;
        let mut documents = Vec::new();
        for (tier, name) in tiers.iter().zip(MCP_LANGUAGES) {
            if language.is_some_and(|wanted| wanted != name) {
                continue;
            }
            let Some(producer) = tier.producer_id.as_deref() else {
                continue;
            };
            let mut statement = self.db.prepare_cached(
                "SELECT c.path,c.state,c.diagnostic,
                        COALESCE(rp.macro_invocation,rt.macro_invocation)+COALESCE(rp.attribute_item,rt.attribute_item)+COALESCE(rp.macro_definition,rt.macro_definition)+COALESCE(rp.other,rt.other)>0,
                        COALESCE(rp.capped,rt.capped),COALESCE(rp.omitted,rt.omitted),COALESCE(rp.captured_diagnostics,rt.captured_diagnostics)
                 FROM semantic_coverage c LEFT JOIN semantic_coverage_reasons rp ON rp.payload_id=c.payload_id
                 LEFT JOIN semantic_coverage_reasons rt ON rt.tuple_id=c.tuple_id
                 WHERE c.revision_id=?1 AND c.producer_id=?2 AND c.language=?3 AND c.selected=1
                   AND c.state IN ('failed','partial') AND (?4 IS NULL OR c.path=?4)",
            )?;
            let mut read = |key: &str, path: Option<&str>| -> Result<()> {
                for row in statement.query_map(params![key, producer, name, path], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, Option<String>>(2)?,
                        [
                            row.get::<_, Option<bool>>(3)?,
                            row.get::<_, Option<bool>>(4)?,
                            row.get::<_, Option<bool>>(5)?,
                            row.get::<_, Option<bool>>(6)?,
                        ],
                    ))
                })? {
                    let (path, state, diagnostic, reasons) = row?;
                    let failed = state == "failed";
                    documents.push(CoverageDocument {
                        language: name,
                        failed,
                        reasons: if failed {
                            vec![failed_reason(diagnostic.as_deref())]
                        } else {
                            partial_reasons(reasons)
                        },
                        path,
                    });
                }
                Ok(())
            };
            read(&selected.key, None)?;
            for document in &tier.documents {
                if document.projection.semantic_status == crate::model::SemanticStatus::OlderBasis {
                    let basis = semantic_pin_key(document.projection.semantic_basis_pin);
                    read(&basis, Some(&document.path))?;
                }
            }
        }
        documents.sort_by(|a, b| {
            (
                crate::semantic_records::language_order(a.language),
                !a.failed,
                &a.path,
            )
                .cmp(&(
                    crate::semantic_records::language_order(b.language),
                    !b.failed,
                    &b.path,
                ))
        });
        Ok(documents)
    }

    /// Bindings for measured calls of the admitted head, each under its document language's
    /// producer (#483). `language` is the selected declaration's, which names the producer
    /// and, without calls, the note.
    /// `bound` is the calls' bindings, in call order, when the caller already read them from this
    /// snapshot with the same producer (#1822).
    pub(super) fn mcp_call_semantics_of<'c>(
        &self,
        explicit: Option<&str>,
        owner_document: &crate::native_records::DocumentKey,
        calls: impl IntoIterator<Item = &'c crate::native_records::Call>,
        bound: Option<Vec<Option<CallSemantic>>>,
    ) -> Result<McpSemantic> {
        let selected = self.selected(None)?;
        let mut reader = SemanticCalls::new(&self.db, &selected, explicit)?;
        reader.selection.relabel(&self.auto_run);
        let calls: Vec<_> = calls.into_iter().collect();
        let language = owner_document.language.as_str();
        let mut call_documents: BTreeSet<_> =
            calls.iter().map(|call| (*call.document).clone()).collect();
        call_documents.insert(owner_document.clone());
        let mut languages: BTreeSet<&str> = calls
            .iter()
            .map(|call| call.document.language.as_str())
            .collect();
        if languages.is_empty() {
            languages.insert(language);
        }
        let mut notes: Vec<String> = Vec::new();
        for note in languages
            .into_iter()
            .filter_map(|l| reader.selection.note(l))
        {
            if !notes.contains(&note) {
                notes.push(note);
            }
        }
        let semantic = match bound {
            Some(bound) => {
                ensure!(
                    bound.len() == calls.len(),
                    "store_unavailable: bindings do not match their calls"
                );
                bound
            }
            None => calls
                .into_iter()
                .map(|call| reader.call(call))
                .collect::<Result<Vec<_>>>()?,
        };
        let mut documents = Vec::new();
        for document in call_documents {
            let Some(producer) = reader.selection.producer(&document.language) else {
                continue;
            };
            if let Some(projection) = native_first::semantic_projection_for(
                &self.db,
                selected.pin,
                producer,
                &document.language,
                &document.path,
            )? {
                documents.push(crate::model::DocumentSemanticStatus {
                    producer_id: producer.to_owned(),
                    language: document.language,
                    path: document.path,
                    projection,
                });
            }
        }
        Ok(McpSemantic {
            documents,
            producer_id: reader.selection.named(language).map(str::to_owned),
            note: (!notes.is_empty()).then(|| notes.join("; ")),
            calls: semantic,
        })
    }
}

/// At most this many semantic rows are admitted into one architecture snapshot (#523).
const ARCHITECTURE_SEMANTIC_ROWS: usize = 2_000_000;
/// An architecture read checks its caller this often, in admitted semantic rows (#1245).
const CHECK_EVERY_ROWS: usize = 256;

/// Read only state identities, never anchor payloads, in the admitted native transaction.
pub(crate) fn architecture_document_fingerprint(
    db: &Connection,
    pin: IndexPin,
    defaults: &DefaultProducers,
    document: &DocumentKey,
) -> Result<([u8; 32], crate::architecture_inputs::SemanticInputState)> {
    use crate::architecture_inputs::{
        SemanticFreshnessState, SemanticInputState, SemanticTupleState,
    };
    let producer = defaults.producer(&document.language);
    let Some(producer) = producer else {
        let state = SemanticInputState::default();
        return Ok((state.fingerprint(), state));
    };
    let projection = super::native_first::semantic_projection_for(
        db,
        pin,
        producer,
        &document.language,
        &document.path,
    )?;
    let historical = projection
        .as_ref()
        .filter(|projection| !projection.semantic_status.is_pending());
    let basis_pin = historical.map_or(pin, |projection| projection.semantic_basis_pin);
    let key = semantic_pin_key(basis_pin);
    let tuple: Option<(i64, bool, String, Option<i64>)> = db.query_row(
        "SELECT tuple_id,selected,state,payload_id FROM semantic_coverage WHERE revision_id=?1 AND producer_id=?2 AND language=?3 AND path=?4",
        params![key, producer, document.language, document.path],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
    ).optional()?;
    let pending = projection
        .as_ref()
        .is_some_and(|projection| projection.semantic_status.is_pending());
    ensure!(
        pending || tuple.is_some(),
        SelectedIntegrity(if historical.is_some() {
            "incompatible_index: eligible projection tuple missing".into()
        } else {
            "missing architecture semantic tuple".into()
        })
    );
    let tuple_state = tuple
        .as_ref()
        .map(|(_, selected, state, payload)| SemanticTupleState {
            selected: *selected,
            state: state.clone(),
            payload_id: *payload,
        });
    let mut freshness_state = None;
    if let Some((tuple, selected, state, payload)) = tuple {
        let mut statement = db.prepare_cached(
            "SELECT basis_id,freshness FROM semantic_coverage_freshness WHERE revision_id=?1 AND tuple_id=?2 ORDER BY basis_id",
        )?;
        let freshness = statement
            .query_map(params![key, tuple], |row| {
                Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
            })?
            .collect::<rusqlite::Result<BTreeMap<_, _>>>()?;
        for value in freshness.values() {
            let _: sem::Freshness = semantic_enum(value.clone())?;
        }
        freshness_state = Some(SemanticFreshnessState {
            basis_pin,
            values: freshness,
        });
        // Read B requires freshness when it consumes a proof, not for unused bases.
        if !pending && selected && matches!(state.as_str(), "complete" | "partial") {
            ensure!(
                payload.is_some(),
                SelectedIntegrity("incompatible_index: architecture tuple names no payload".into())
            );
        }
    }
    let state = SemanticInputState {
        default_producer: Some(producer.to_owned()),
        projection,
        tuple: tuple_state,
        freshness: freshness_state,
    };
    Ok((state.fingerprint(), state))
}

#[cfg(feature = "test-support")]
static TEST_SEMANTIC_ROWS: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(ARCHITECTURE_SEMANTIC_ROWS);

#[cfg(feature = "test-support")]
static TEST_SEMANTIC_METADATA: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(ARCHITECTURE_SEMANTIC_ROWS);
#[cfg(feature = "test-support")]
static TEST_SEMANTIC_LOOKUPS: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(ARCHITECTURE_SEMANTIC_ROWS);

#[cfg(feature = "test-support")]
pub fn set_architecture_semantic_metadata_for_tests(limit: usize) {
    TEST_SEMANTIC_METADATA.store(limit, std::sync::atomic::Ordering::Release);
}

#[cfg(feature = "test-support")]
pub fn set_architecture_semantic_lookups_for_tests(limit: usize) {
    TEST_SEMANTIC_LOOKUPS.store(limit, std::sync::atomic::Ordering::Release);
}

pub(super) fn architecture_metadata_limit() -> usize {
    #[cfg(feature = "test-support")]
    return TEST_SEMANTIC_METADATA.load(std::sync::atomic::Ordering::Acquire);
    #[cfg(not(feature = "test-support"))]
    ARCHITECTURE_SEMANTIC_ROWS
}

fn lookups_limit() -> usize {
    #[cfg(feature = "test-support")]
    return TEST_SEMANTIC_LOOKUPS.load(std::sync::atomic::Ordering::Acquire);
    #[cfg(not(feature = "test-support"))]
    ARCHITECTURE_SEMANTIC_ROWS
}

/// Lower the semantic evidence row bound, so a test's small revision can reach it.
#[cfg(feature = "test-support")]
pub fn set_architecture_semantic_rows_for_tests(limit: usize) {
    TEST_SEMANTIC_ROWS.store(limit, std::sync::atomic::Ordering::Release);
}

fn semantic_rows_limit() -> usize {
    #[cfg(feature = "test-support")]
    return TEST_SEMANTIC_ROWS.load(std::sync::atomic::Ordering::Acquire);
    #[cfg(not(feature = "test-support"))]
    ARCHITECTURE_SEMANTIC_ROWS
}

fn architecture_derived_from(
    capture_id: Option<i64>,
    provenance_id: Option<String>,
    record_kind: Option<String>,
    fact_digest: Option<String>,
) -> Result<Option<sem::DerivedFrom>> {
    match (capture_id, provenance_id, record_kind, fact_digest) {
        (None, None, None, None) => Ok(None),
        (Some(_), Some(provenance_id), Some(record_kind), Some(fact_digest)) => {
            Ok(Some(sem::DerivedFrom {
                provenance_id,
                record_kind: semantic_enum(record_kind)?,
                fact_digest,
            }))
        }
        _ => Err(SelectedIntegrity("incompatible_index: corrupt raw proof link".into()).into()),
    }
}

/// Bindings of each document under its language's default producer (#483), for
/// architecture references and rules (#523). Only rows of a selected, complete or partial
/// coverage tuple whose proof is not `stale` are read; anything else stays syntax-only.
/// Possibly stale rows, such as the evidence S carries forward after an edit, are read until
/// a producer re-run replaces them, each labelled with its own freshness (#936, owner ruling
/// 2026-11-12). An internal call target must also be confirmed current (`stale_target = 0`),
/// and an internal target outside the snapshot's documents is left out.
pub(super) fn architecture_semantic(
    db: &Connection,
    revision_key: &str,
    documents: &mut [crate::architecture_inputs::DocumentInput],
    check: &mut impl FnMut() -> Result<()>,
) -> Result<()> {
    architecture_semantic_within(
        db,
        revision_key,
        documents,
        check,
        architecture_metadata_limit(),
    )
}

/// Dependency discovery is separate from output evidence admission: alternatives do not
/// become anchors, metadata, or extra semantic-row charges. A document's endpoints are the
/// checkout documents named by its fresh calls, use-site references and `extends`/`implements`
/// relationships, and by their alternatives. The output cursors visit every row that can
/// declare one and note it as they read it; this adds only the alternatives they never read:
/// the candidates and possible dispatch of the bindings the call cursor visited (`bindings`),
/// and the candidates of every fresh use-site reference. Import admits candidates only on
/// `ambiguous` references, which the reference cursor skips outside a historical read, so
/// this reads them here. The payload was validated and bounded on import.
fn architecture_alternative_endpoints(
    db: &Connection,
    (revision, tuple, payload, historical): (&str, i64, i64, bool),
    bindings: &std::collections::HashSet<i64>,
    locate: &impl Fn(Option<&str>, Option<&str>) -> Option<usize>,
    endpoints: &mut BTreeSet<usize>,
    check: &mut impl FnMut() -> Result<()>,
) -> Result<()> {
    let mut rows = 0usize;
    let mut calls = db.prepare_cached(
        "SELECT c.binding_id,c.internal_language,c.internal_path FROM semantic_call_bindings b
           JOIN semantic_call_candidates c ON c.binding_id=b.binding_id
           WHERE b.payload_id=?1 AND b.call_id IS NOT NULL AND c.kind='internal'
         UNION ALL SELECT c.binding_id,c.internal_language,c.internal_path FROM semantic_call_bindings b
           JOIN semantic_call_possible_dispatch c ON c.binding_id=b.binding_id
           WHERE b.payload_id=?1 AND b.call_id IS NOT NULL AND c.kind='internal'",
    )?;
    let mut cursor = calls.query([payload])?;
    while let Some(row) = cursor.next()? {
        if rows.is_multiple_of(CHECK_EVERY_ROWS) {
            check()?;
        }
        rows += 1;
        if bindings.contains(&row.get::<_, i64>(0)?) {
            endpoints.extend(locate(
                row.get_ref(1)?.as_str_or_null()?,
                row.get_ref(2)?.as_str_or_null()?,
            ));
        }
    }
    drop(cursor);
    let mut references = db.prepare_cached(
        "SELECT c.internal_language,c.internal_path FROM semantic_reference_candidates c
         JOIN semantic_references r ON r.payload_id=c.payload_id AND r.reference_id=c.reference_id
         JOIN semantic_provenance p ON p.payload_id=r.payload_id AND p.ordinal=r.provenance_ordinal
         LEFT JOIN semantic_coverage_freshness f ON f.revision_id=?2 AND f.tuple_id=?3 AND f.basis_id=p.basis_id
         WHERE c.payload_id=?1 AND c.kind='internal' AND r.site='use'
           AND (?4 OR f.basis_id IS NULL OR f.freshness<>'stale')",
    )?;
    let mut cursor = references.query(params![payload, revision, tuple, historical])?;
    while let Some(row) = cursor.next()? {
        if rows.is_multiple_of(CHECK_EVERY_ROWS) {
            check()?;
        }
        rows += 1;
        endpoints.extend(locate(
            row.get_ref(0)?.as_str_or_null()?,
            row.get_ref(1)?.as_str_or_null()?,
        ));
    }
    Ok(())
}

/// The order of one call's binding rows, as `call_selection::representative_key` orders them:
/// a row that asserts a target first, then the raw fact digest, then the stable proof identity,
/// never the provenance ID minted from the reading revision (#1310). The least represents it.
type RowKey = (bool, Option<String>, sem::ProofIdentity);

fn representative_key(
    unresolved: bool,
    fact_digest: Option<String>,
    proof: sem::ProofIdentity,
) -> RowKey {
    (unresolved, fact_digest, proof)
}

/// Orders one document's anchors independently of the storage plan and of the reading native
/// revision: anchors at the same range follow their stable proof identity, never the provenance
/// ID minted from the revision (#1310). The sort is stable, so a call and a reference of one
/// proof keep the call, which is pushed first.
fn order_anchors(anchors: &mut [crate::architecture_inputs::SemanticAnchor]) {
    anchors.sort_by(|a, b| {
        (a.range.start, a.range.end, &a.proof).cmp(&(b.range.start, b.range.end, &b.proof))
    });
}

/// `architecture_semantic` with `metadata_limit` proof metadata and lookup dependency rows.
fn architecture_semantic_within(
    db: &Connection,
    revision_key: &str,
    documents: &mut [crate::architecture_inputs::DocumentInput],
    check: &mut impl FnMut() -> Result<()>,
    metadata_limit: usize,
) -> Result<()> {
    architecture_semantic_for_sources(
        db,
        revision_key,
        documents,
        ArchitectureSemanticSources::All,
        check,
        metadata_limit,
    )
    .map(|_| ())
}

pub(crate) enum ArchitectureSemanticSources<'a> {
    All,
    Sources {
        keys: BTreeSet<DocumentKey>,
        retained: BTreeMap<DocumentKey, crate::architecture_identity::SemanticReadCounts>,
    },
    /// Explore needs only current type-role references. Outcomes still address the core's
    /// full inventory (including endpoints whose source is not needed by this lookup).
    CurrentTypeReferences(&'a [DocumentKey]),
}

#[derive(Default, serde::Serialize)]
pub struct ArchitectureSemanticCounts {
    pub sources: BTreeMap<DocumentKey, crate::architecture_identity::SemanticReadCounts>,
    /// The existing producer selection performs no evidence admission charges.
    pub global: crate::architecture_identity::SemanticReadCounts,
}

pub(crate) fn architecture_semantic_for_sources(
    db: &Connection,
    revision_key: &str,
    documents: &mut [crate::architecture_inputs::DocumentInput],
    selection: ArchitectureSemanticSources<'_>,
    check: &mut impl FnMut() -> Result<()>,
    metadata_limit: usize,
) -> Result<ArchitectureSemanticCounts> {
    use crate::architecture_identity::SemanticReadCounts;
    use crate::architecture_inputs::{
        RowProvenance, SemanticAnchor, SemanticMetadata, SemanticOutcome, SemanticRelationship,
    };
    use std::cell::{Cell, RefCell};
    use std::sync::Arc;
    let defaults = default_producers(db, revision_key)?;
    let pin_text = revision_key
        .strip_prefix("pin:v1:")
        .context(SelectedIntegrity("invalid architecture pin".into()))?;
    let (generation, revision) = pin_text
        .rsplit_once(':')
        .context(SelectedIntegrity("invalid architecture pin".into()))?;
    let pin = IndexPin {
        index_generation: generation
            .parse()
            .map_err(|_| SelectedIntegrity("invalid architecture generation".into()))?,
        index_revision: revision
            .parse()
            .map_err(|_| SelectedIntegrity("invalid architecture revision".into()))?,
    };
    ensure!(
        pin.index_revision > 0 && semantic_pin_key(pin) == revision_key,
        SelectedIntegrity("invalid architecture pin".into())
    );
    // Snapshot documents by language, then path.
    // A revision has one source set; its documents are keyed by language and path.
    let type_references_only = matches!(
        selection,
        ArchitectureSemanticSources::CurrentTypeReferences(_)
    );
    let inventory: std::borrow::Cow<'_, [DocumentKey]> = match &selection {
        ArchitectureSemanticSources::CurrentTypeReferences(inventory) => {
            std::borrow::Cow::Borrowed(inventory)
        }
        _ => std::borrow::Cow::Owned(documents.iter().map(|doc| doc.key.clone()).collect()),
    };
    let mut index: HashMap<&str, HashMap<&str, usize>> = HashMap::new();
    for (i, key) in inventory.iter().enumerate() {
        if type_references_only {
            check()?;
        }
        ensure!(
            index
                .entry(&key.language)
                .or_default()
                .insert(&key.path, i)
                .is_none(),
            SelectedIntegrity("duplicate architecture document".into())
        );
    }
    let locate = |language: Option<&str>, path: Option<&str>| {
        index
            .get(language?)
            .and_then(|paths| paths.get(path?))
            .copied()
    };
    let counts = RefCell::new(vec![SemanticReadCounts::default(); documents.len()]);
    if let ArchitectureSemanticSources::Sources { keys, retained } = &selection {
        let known: BTreeSet<_> = documents.iter().map(|doc| &doc.key).collect();
        ensure!(
            keys.iter().all(|key| known.contains(key))
                && retained.keys().all(|key| known.contains(key)),
            SelectedIntegrity("unknown architecture semantic source".into())
        );
        for (i, document) in documents.iter().enumerate() {
            if !keys.contains(&document.key) {
                counts.borrow_mut()[i] = *retained.get(&document.key).context(
                    SelectedIntegrity("missing retained architecture semantic counts".into()),
                )?;
            }
        }
    }
    let totals = counts.borrow().iter().try_fold(
        SemanticReadCounts::default(),
        |mut total, count| -> Result<_> {
            total.rows = total
                .rows
                .checked_add(count.rows)
                .context("bounded_work: architecture semantic evidence")?;
            total.metadata = total
                .metadata
                .checked_add(count.metadata)
                .context("bounded_work: architecture proof metadata")?;
            total.lookups = total
                .lookups
                .checked_add(count.lookups)
                .context("bounded_work: architecture lookup dependencies")?;
            Ok(total)
        },
    )?;
    ensure!(
        totals.rows <= semantic_rows_limit(),
        "bounded_work: architecture semantic evidence"
    );
    let mut rows = totals.rows;
    let mut metadata_rows = totals
        .metadata
        .checked_add(totals.lookups)
        .context("bounded_work: architecture proof metadata")?;
    ensure!(
        metadata_rows <= metadata_limit,
        "bounded_work: architecture proof metadata"
    );
    let mut lookup_rows = totals.lookups;
    ensure!(
        lookup_rows <= lookups_limit(),
        "bounded_work: architecture lookup dependencies"
    );
    let source = Cell::new(0usize);
    let mut fresh_rows = 0usize;
    // Every admitted row counts toward the bound, and every `CHECK_EVERY_ROWS` of them the
    // caller's check runs, so one large payload's cursors cannot keep a read from giving
    // way to a publication for long (#1245).
    let mut admit = |check: &mut dyn FnMut() -> Result<()>| -> Result<()> {
        rows += 1;
        fresh_rows += 1;
        counts.borrow_mut()[source.get()].rows += 1;
        ensure!(
            rows <= semantic_rows_limit(),
            "bounded_work: architecture semantic evidence"
        );
        if fresh_rows.is_multiple_of(CHECK_EVERY_ROWS) {
            check()?;
        }
        Ok(())
    };
    let sid = |bytes: Option<&[u8]>| -> Result<Option<String>> {
        bytes
            .map(|bytes| {
                id_codec::decode_sid(bytes).map_err(|_| {
                    anyhow::Error::from(SelectedIntegrity("invalid semantic target ID".into()))
                })
            })
            .transpose()
    };
    // Stored offsets are nonnegative and ordered; anything else is a corrupt row.
    let range = |start: i64, end: i64| -> Result<crate::native_records::Range> {
        match (usize::try_from(start), usize::try_from(end)) {
            (Ok(start), Ok(end)) if start <= end => Ok(crate::native_records::Range { start, end }),
            _ => Err(SelectedIntegrity("corrupt semantic offset".into()).into()),
        }
    };
    // The closed dispatch enum: direct and constructor calls are direct.
    let direct = |dispatch: &str| -> Result<bool> {
        match dispatch {
            "direct" | "constructor" => Ok(true),
            "virtual" | "interface" | "dynamic" | "unknown" => Ok(false),
            _ => Err(SelectedIntegrity("corrupt semantic call dispatch".into()).into()),
        }
    };
    let mut tuples = Vec::new();
    for (i, doc) in documents.iter_mut().enumerate() {
        match &selection {
            ArchitectureSemanticSources::Sources { keys, .. } if !keys.contains(&doc.key) => {
                continue;
            }
            _ => {}
        }
        let Some(producer) = defaults.producer(&doc.key.language) else {
            continue;
        };
        check()?;
        let projection = super::native_first::semantic_projection_for(
            db,
            pin,
            producer,
            &doc.key.language,
            &doc.key.path,
        )?;
        doc.semantic.projection = projection.clone();
        if type_references_only && projection.is_some() {
            continue;
        }
        // Pending still selects the producer, but publishes no semantic rows.
        doc.semantic.producer_id = Some(producer.to_owned());
        if projection
            .as_ref()
            .is_some_and(|p| p.semantic_status.is_pending())
        {
            doc.semantic.boundary = true;
            continue;
        }
        let tuple = if projection.is_some() {
            super::native_first::projection_tuple(
                db,
                pin,
                producer,
                &doc.key.language,
                &doc.key.path,
            )?
            .map(|(_, tuple, _)| tuple)
        } else {
            db.query_row(
                "SELECT tuple_id FROM semantic_coverage WHERE revision_id=?1 AND producer_id=?2 AND language=?3 AND path=?4",
                params![revision_key, producer, doc.key.language, doc.key.path], |row| row.get(0),
            ).optional()?
        };
        let tuple = tuple.context(SelectedIntegrity(
            "missing architecture semantic tuple".into(),
        ))?;
        let (selected, state): (bool, String) = db.query_row(
            "SELECT selected,state FROM semantic_coverage WHERE tuple_id=?1",
            [tuple],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        doc.semantic.coverage_state = Some(state.clone());
        if selected && matches!(state.as_str(), "complete" | "partial") {
            tuples.push((
                tuple,
                i,
                producer.to_owned(),
                state == "complete",
                projection,
            ));
        }
    }
    // Only selected rows are loaded. Proof identities and basis metadata are keyed by
    // tuple/provenance; raw proof bytes and full semantic snapshots are never scanned.
    let mut proof = db.prepare_cached(
        "SELECT p.ordinal,pay.content_hash,p.evidence_kind,p.capture_id,
                CASE WHEN p.derived_from_provenance_id IS NULL THEN NULL ELSE lower(hex(p.derived_from_provenance_id)) END,r.record_kind,
                r.fact_digest,
                b.producer_id,b.producer_version,b.producer_hash,b.artifact_hash,b.language,
                b.source_set_id,b.captured_native_revision_id,b.source_manifest_hash,
                b.toolchain_hash,b.config_hash,b.dependency_hash,b.basis_id
         FROM semantic_provenance p LEFT JOIN semantic_payloads pay ON pay.payload_id=p.payload_id
         JOIN semantic_basis b ON b.payload_id=p.payload_id AND b.basis_id=p.basis_id
         LEFT JOIN semantic_raw_proofs r ON r.capture_id=p.capture_id AND r.proof_id=p.derived_from_provenance_id
         WHERE p.payload_id=?1 AND p.ordinal=?2",
    )?;
    let mut lookup_dependencies = db.prepare_cached(
        "SELECT lookup_key FROM semantic_basis_lookup_dependencies WHERE basis_id=?1 ORDER BY ordinal",
    )?;
    // The fields a row's basis and projection determine, and its payload's content hash, built
    // at the first row of each tuple and basis and shared by the rest (#1247), with the lookup
    // dependency rows that build read: every later row of the basis is charged them too, so
    // the bound is unchanged.
    type Fields = Arc<BTreeMap<String, serde_json::Value>>;
    let mut shared_fields: HashMap<(i64, i64), (Fields, usize)> = HashMap::new();
    // Each distinct evidence kind is allocated once per read (#1247).
    let mut evidence_kinds: HashMap<String, Arc<str>> = HashMap::new();
    let mut metadata = |pp: &super::semantic_payload::PayloadProjection<'_>,
                        tuple: i64,
                        ordinal: i64,
                        projection: Option<&crate::model::SemanticProjection>|
     -> Result<SemanticMetadata> {
        metadata_rows += 1;
        counts.borrow_mut()[source.get()].metadata += 1;
        ensure!(
            metadata_rows <= metadata_limit,
            "bounded_work: architecture proof metadata"
        );
        let payload = pp.payload_id.context(SelectedIntegrity(
            "incompatible_index: architecture tuple names no payload".into(),
        ))?;
        let (evidence_kind, basis_id, derivation, basis) =
            proof.query_row(params![payload, ordinal], |row| {
                let evidence_kind = row.get::<_, String>(2)?;
                // The payload's content hash and the raw proof's fact digest are BLOBs,
                // decoded below so a wrong length fails typed (#1248 PR 2).
                let derivation = (
                    row.get::<_, Option<i64>>(3)?,
                    row.get::<_, Option<String>>(4)?,
                    row.get::<_, Option<String>>(5)?,
                    row.get::<_, Option<Vec<u8>>>(6)?,
                );
                let basis_id = row.get::<_, i64>(18)?;
                // Every row of a basis joins the same `semantic_basis` row, and every row of
                // the payload its one `semantic_payloads` row.
                let basis = if shared_fields.contains_key(&(tuple, basis_id)) {
                    None
                } else {
                    Some((
                        json!({"producerId":row.get::<_, String>(7)?,"producerVersion":row.get::<_, String>(8)?,"producerHash":row.get::<_, String>(9)?,"artifactHash":row.get::<_, String>(10)?,"language":row.get::<_, String>(11)?,"sourceSetId":row.get::<_, String>(12)?,"revisionId":row.get::<_, String>(13)?,"sourceManifestHash":row.get::<_, String>(14)?,"toolchainHash":row.get::<_, String>(15)?,"configHash":row.get::<_, String>(16)?,"dependencyHash":row.get::<_, String>(17)?}),
                        row.get::<_, Option<Vec<u8>>>(1)?,
                    ))
                };
                Ok((evidence_kind, basis_id, derivation, basis))
            })?;
        let evidence_kind = match evidence_kinds.get(evidence_kind.as_str()) {
            Some(kind) => kind.clone(),
            None => {
                let kind: Arc<str> = Arc::from(evidence_kind.as_str());
                evidence_kinds.insert(evidence_kind, kind.clone());
                kind
            }
        };
        let first = basis
            .map(|(basis, content_hash)| {
                // NULL only for a payload stored without its content hash: corrupt.
                let content_hash = content_hash.context(SelectedIntegrity(
                    "incompatible_index: semantic payload without its content hash".into(),
                ))?;
                let content_hash = id_codec::decode_digest(&content_hash)?;
                Ok::<_, anyhow::Error>((
                    basis,
                    content_hash,
                    semantic_variant(&pp.freshness(basis_id)?)?,
                ))
            })
            .transpose()?;
        let (capture, proof, kind, digest) = derivation;
        let digest = digest
            .map(|digest| id_codec::decode_digest(&digest))
            .transpose()?;
        let derived_from = architecture_derived_from(capture, proof, kind, digest)?;
        let shared = match first {
            Some((mut basis, content_hash, historical)) => {
                ensure!(
                    matches!(historical.as_str(), "fresh" | "possiblyStale" | "stale"),
                    SelectedIntegrity("invalid architecture freshness".into())
                );
                let mut dependencies = Vec::new();
                let mut dependency_rows = lookup_dependencies.query([basis_id])?;
                while let Some(row) = dependency_rows.next()? {
                    metadata_rows += 1;
                    lookup_rows += 1;
                    counts.borrow_mut()[source.get()].lookups += 1;
                    ensure!(
                        metadata_rows <= metadata_limit && lookup_rows <= lookups_limit(),
                        "bounded_work: architecture lookup dependencies"
                    );
                    dependencies.push(row.get::<_, String>(0)?);
                }
                let charged = dependencies.len();
                basis["lookupDependencies"] = json!(dependencies);
                let mut fields = BTreeMap::new();
                fields.insert("historicalContentHash".into(), json!(content_hash));
                fields.insert("basis".into(), basis);
                crate::architecture_inputs::set_freshness_fields(
                    &mut fields,
                    &historical,
                    projection,
                )?;
                let shared = Arc::new(fields);
                shared_fields.insert((tuple, basis_id), (shared.clone(), charged));
                shared
            }
            None => {
                let (shared, charged) = &shared_fields[&(tuple, basis_id)];
                metadata_rows += charged;
                lookup_rows += charged;
                counts.borrow_mut()[source.get()].lookups += charged;
                ensure!(
                    metadata_rows <= metadata_limit && lookup_rows <= lookups_limit(),
                    "bounded_work: architecture lookup dependencies"
                );
                shared.clone()
            }
        };
        Ok(SemanticMetadata::with_row(
            Arc::new(RowProvenance {
                evidence_kind,
                derived_from,
                basis: basis_id,
            }),
            shared,
        ))
    };
    let mut calls = db.prepare_cached(
        "SELECT b.call_id,b.join_start,b.join_end,b.resolution,b.declared_kind,
                b.declared_internal_syntax_id,b.declared_internal_language,b.declared_internal_path,
                b.dispatch,b.stale_target,b.provenance_ordinal,b.binding_id,b.join_status,b.join_kind,b.join_document_language,b.join_document_path,COALESCE(b.join_native_revision_id,?6),p.basis_id,r.fact_digest,b.capture_bound,
                p.capture_id IS NOT NULL AND r.capture_id IS NULL,b.declared_external_symbol
         FROM semantic_call_bindings b
         JOIN semantic_provenance p ON p.payload_id=b.payload_id AND p.ordinal=b.provenance_ordinal
         LEFT JOIN semantic_raw_proofs r ON r.capture_id=p.capture_id AND r.proof_id=p.derived_from_provenance_id
         LEFT JOIN semantic_coverage_freshness f ON f.revision_id=?5 AND f.tuple_id=?7 AND f.basis_id=p.basis_id
         WHERE b.payload_id=?1 AND b.call_id IS NOT NULL AND (?4 OR f.basis_id IS NULL OR f.freshness<>'stale')
            AND b.join_document_language=?2 AND b.join_document_path=?3 AND NOT ?8",
    )?;
    let mut references = db.prepare_cached(
        "SELECT r.start_byte,r.end_byte,r.resolution,r.declared_internal_syntax_id,
                r.declared_internal_language,r.declared_internal_path,r.provenance_ordinal,
                 EXISTS(SELECT 1 FROM semantic_reference_roles o
                        WHERE o.payload_id=r.payload_id AND o.reference_id=r.reference_id AND o.role='type') AS type_role,
                 r.reference_id,p.basis_id,r.declared_kind
         FROM semantic_references r
         JOIN semantic_provenance p ON p.payload_id=r.payload_id AND p.ordinal=r.provenance_ordinal
         LEFT JOIN semantic_coverage_freshness f ON f.revision_id=?3 AND f.tuple_id=?4 AND f.basis_id=p.basis_id
         WHERE r.payload_id=?1 AND r.site='use' AND (?2 OR f.basis_id IS NULL OR f.freshness<>'stale')
            AND (?2 OR (r.resolution='resolved' AND r.declared_kind='internal') OR r.resolution='external')
            AND (NOT ?5 OR type_role)",
    )?;
    let mut relationships = db.prepare_cached(
        "SELECT t.kind,t.source_internal_syntax_id,t.target_kind,t.target_internal_syntax_id,
                t.target_internal_language,t.target_internal_path,t.provenance_ordinal,
                t.source_internal_language,t.source_internal_path,COALESCE(t.source_internal_native_revision_id,?5),
                CASE WHEN t.target_kind='internal' THEN COALESCE(t.target_internal_native_revision_id,?5) END,t.target_external_scheme,t.target_external_symbol,
                t.target_external_scope,t.target_external_language,t.target_external_path,p.basis_id
         FROM semantic_type_relationships t
         JOIN semantic_provenance p ON p.payload_id=t.payload_id AND p.ordinal=t.provenance_ordinal
         LEFT JOIN semantic_coverage_freshness f ON f.revision_id=?3 AND f.tuple_id=?4 AND f.basis_id=p.basis_id
         WHERE t.payload_id=?1 AND (?2 OR f.basis_id IS NULL OR f.freshness<>'stale') AND t.source_kind='internal'
            AND t.kind IN ('extends','implements') AND NOT ?6
         ORDER BY t.ordinal",
    )?;
    let mut call_endpoints = db.prepare_cached(
        "SELECT declared_kind,declared_internal_language,declared_internal_path,declared_internal_syntax_id,CASE WHEN declared_kind='internal' THEN COALESCE(declared_internal_native_revision_id,?2) END,declared_external_scheme,declared_external_symbol,declared_external_scope,declared_external_language,declared_external_path,'declared' FROM semantic_call_bindings WHERE binding_id=?1
         UNION ALL SELECT kind,internal_language,internal_path,internal_syntax_id,CASE WHEN kind='internal' THEN COALESCE(internal_native_revision_id,?2) END,external_scheme,external_symbol,external_scope,external_language,external_path,'candidate' FROM semantic_call_candidates WHERE binding_id=?1
         UNION ALL SELECT kind,internal_language,internal_path,internal_syntax_id,CASE WHEN kind='internal' THEN COALESCE(internal_native_revision_id,?2) END,external_scheme,external_symbol,external_scope,external_language,external_path,'dispatch' FROM semantic_call_possible_dispatch WHERE binding_id=?1",
    )?;
    let mut reference_endpoints = db.prepare_cached(
        "SELECT declared_kind,declared_internal_language,declared_internal_path,declared_internal_syntax_id,CASE WHEN declared_kind='internal' THEN COALESCE(declared_internal_native_revision_id,?3) END,declared_external_scheme,declared_external_symbol,declared_external_scope,declared_external_language,declared_external_path,'declared' FROM semantic_references WHERE payload_id=?1 AND reference_id=?2
         UNION ALL SELECT kind,internal_language,internal_path,internal_syntax_id,CASE WHEN kind='internal' THEN COALESCE(internal_native_revision_id,?3) END,external_scheme,external_symbol,external_scope,external_language,external_path,'candidate' FROM semantic_reference_candidates WHERE payload_id=?1 AND reference_id=?2",
    )?;
    let eligible: std::cell::RefCell<HashMap<(String, usize, IndexPin), bool>> =
        std::cell::RefCell::default();
    for (tuple, i, producer, complete, projection) in tuples {
        source.set(i);
        let historical = projection.is_some();
        let endpoint = |language: Option<&str>, path: Option<&str>| -> Result<Option<usize>> {
            let Some(target) = locate(language, path) else {
                return Ok(None);
            };
            if let Some(projection) = &projection {
                // One eligibility read per target document and basis (#934): every
                // endpoint of every projected row asks, and the answer is the document's.
                let basis = projection.semantic_basis_pin;
                let known = eligible
                    .borrow()
                    .get(&(producer.clone(), target, basis))
                    .copied();
                let current = match known {
                    Some(current) => current,
                    None => {
                        let doc = &inventory[target];
                        let current = super::native_first::endpoint_boundary(
                            db,
                            pin,
                            &producer,
                            &doc.language,
                            &doc.path,
                            basis,
                        )?
                        .is_none();
                        eligible
                            .borrow_mut()
                            .insert((producer.clone(), target, basis), current);
                        current
                    }
                };
                if !current {
                    return Ok(None);
                }
            }
            Ok(Some(target))
        };
        check()?;
        let key = projection.as_ref().map_or_else(
            || revision_key.to_owned(),
            |projection| semantic_pin_key(projection.semantic_basis_pin),
        );
        let pp = super::semantic_payload::project_payload(
            db,
            &key,
            tuple,
            super::semantic_payload::FreshnessSource::Stored,
        )?;
        let payload = pp.payload_id.context(SelectedIntegrity(
            "incompatible_index: architecture tuple names no payload".into(),
        ))?;
        let native = pp.native().to_owned();
        // Dependency-only endpoints (#1308): the output cursors note each row's declared
        // endpoints as they visit it, then `architecture_alternative_endpoints` adds the
        // alternatives they never read.
        let mut endpoint_documents = BTreeSet::new();
        let mut bindings = std::collections::HashSet::new();
        let (language, path) = (
            documents[i].key.language.clone(),
            documents[i].key.path.clone(),
        );
        // One binding per measured call: the row the call graph selects, in the order of its
        // `representative_key`. An unusable one (stale, or outside this snapshot) leaves the
        // call without a binding.
        let mut by_call: BTreeMap<String, (RowKey, Option<SemanticAnchor>)> = BTreeMap::new();
        let mut cursor = calls.query(params![
            payload,
            language,
            path,
            historical,
            key,
            native,
            tuple,
            type_references_only
        ])?;
        while let Some(row) = cursor.next()? {
            admit(&mut *check)?;
            bindings.insert(row.get::<_, i64>(11)?);
            if row.get_ref(4)?.as_str_or_null()? == Some("internal") {
                endpoint_documents.extend(locate(
                    row.get_ref(6)?.as_str_or_null()?,
                    row.get_ref(7)?.as_str_or_null()?,
                ));
            }
            // A missing required freshness row is corruption, never a filtered fact.
            let basis_freshness = pp.freshness(row.get(17)?)?;
            // A derived row's fact digest is its raw proof's (#1248 PR 2): a missing proof is
            // corruption, never an unordered row.
            ensure!(
                !row.get::<_, bool>(20)?,
                SelectedIntegrity("incompatible_index: missing raw proof".into())
            );
            let call_id = id_codec::decode_occ(row.get_ref(0)?.as_blob()?)
                .map_err(|_| SelectedIntegrity("invalid semantic call ID".into()))?;
            let ordinal: i64 = row.get(10)?;
            let (provenance_id, proof) = pp.proof(ordinal)?;
            // Every row's offsets and dispatch decode strictly, used or not.
            let anchor_range = range(row.get(1)?, row.get(2)?)?;
            // #1279: the dispatch read at this tuple's revision (the semantic basis pin for
            // older-basis evidence), through the shared projection: a capture-bound `direct`
            // reads as `unknown` while its target's document differs from the capture. Both
            // the behavior and the historical wire metadata take it.
            let stored_dispatch = row.get_ref(8)?.as_str()?;
            let dispatch = if !row.get::<_, bool>(19)? {
                stored_dispatch
            } else if stored_dispatch != "direct" {
                return Err(SelectedIntegrity(
                    "incompatible_index: corrupt capture-bound call dispatch".into(),
                )
                .into());
            } else if pp
                .unchanged_since_capture(row.get_ref(6)?.as_str()?, row.get_ref(7)?.as_str()?)?
            {
                stored_dispatch
            } else {
                "unknown"
            };
            let is_direct = direct(dispatch)?;
            let is_constructor = dispatch == "constructor";
            // The raw proof's fact digest, decoded strictly (#1248 PR 2).
            let fact_digest = row
                .get::<_, Option<Vec<u8>>>(18)?
                .map(|digest| id_codec::decode_digest(&digest))
                .transpose()?;
            let row_key = representative_key(
                row.get_ref(3)?.as_str()? == "unresolved",
                fact_digest,
                proof.clone(),
            );
            if by_call
                .get(&call_id)
                .is_some_and(|(kept, _)| *kept <= row_key)
            {
                continue;
            }
            let mut binding_metadata = metadata(&pp, tuple, ordinal, projection.as_ref())?;
            if historical {
                binding_metadata.insert(
                    "historicalResolution".into(),
                    json!(row.get::<_, String>(3)?),
                );
                binding_metadata.insert("historicalDispatch".into(), json!(dispatch));
                binding_metadata.insert("historicalJoin".into(), json!({"status":row.get::<_, String>(12)?,"kind":row.get::<_, String>(13)?,"language":row.get::<_, String>(14)?,"path":row.get::<_, String>(15)?,"revisionId":row.get::<_, String>(16)?,"range":anchor_range}));
            }
            let mut eligible_endpoints = true;
            if historical {
                let mut targets = Vec::new();
                let mut external_targets = Vec::new();
                let mut alternatives =
                    call_endpoints.query(params![row.get::<_, i64>(11)?, native])?;
                while let Some(target) = alternatives.next()? {
                    // The declared endpoint is this binding's own row, admitted above (#934).
                    if target.get_ref(10)?.as_str()? != "declared" {
                        admit(&mut *check)?;
                    }
                    if target.get_ref(0)?.as_str_or_null()? == Some("internal") {
                        eligible_endpoints &= endpoint(
                            target.get_ref(1)?.as_str_or_null()?,
                            target.get_ref(2)?.as_str_or_null()?,
                        )?
                        .is_some();
                        targets.push(json!({"role":target.get::<_, String>(10)?,"kind":"internal","language":target.get::<_, String>(1)?,"path":target.get::<_, String>(2)?,"syntaxId":sid(target.get_ref(3)?.as_blob_or_null()?)?,"revisionId":target.get::<_, String>(4)?}));
                    } else if target.get_ref(0)?.as_str_or_null()? == Some("external") {
                        external_targets.push(json!({"role":target.get::<_, String>(10)?,"scheme":target.get::<_, String>(5)?,"symbol":target.get::<_, String>(6)?,"scope":target.get::<_, String>(7)?,"language":target.get::<_, Option<String>>(8)?,"path":target.get::<_, Option<String>>(9)?}));
                    }
                }
                binding_metadata.insert("historicalTargets".into(), json!(targets));
                binding_metadata
                    .insert("historicalExternalTargets".into(), json!(external_targets));
            }
            // What a read at the basis binds: a resolved internal target, confirmed current
            // there and in this snapshot (#934), from a proof that read admits: any not
            // `stale`, possibly stale included (#936).
            let basis_site = basis_freshness != sem::Freshness::Stale
                && row.get_ref(3)?.as_str()? == "resolved"
                && row.get_ref(4)?.as_str_or_null()? == Some("internal")
                && row.get_ref(5)?.as_blob_or_null()?.is_some()
                && row.get::<_, Option<i64>>(9)? == Some(0)
                && locate(
                    row.get_ref(6)?.as_str_or_null()?,
                    row.get_ref(7)?.as_str_or_null()?,
                )
                .is_some();
            let outcome = match (
                row.get_ref(3)?.as_str()?,
                row.get_ref(4)?.as_str_or_null()?,
                sid(row.get_ref(5)?.as_blob_or_null()?)?,
            ) {
                ("resolved", Some("internal"), Some(target)) => {
                    let target_doc = endpoint(
                        row.get_ref(6)?.as_str_or_null()?,
                        row.get_ref(7)?.as_str_or_null()?,
                    )?;
                    // A target not confirmed current, or outside this snapshot, is stale.
                    match (row.get::<_, Option<i64>>(9)?, target_doc) {
                        (Some(0), Some(target_doc)) => {
                            SemanticOutcome::Internal(target_doc, target)
                        }
                        _ if historical => SemanticOutcome::Boundary,
                        _ => {
                            by_call.insert(call_id, (row_key, None));
                            continue;
                        }
                    }
                }
                ("external", ..) => {
                    let name = row.get_ref(21)?.as_str_or_null()?;
                    SemanticOutcome::External(name.map(Arc::from))
                }
                ("ambiguous", ..) => SemanticOutcome::Ambiguous,
                ("unresolved", ..) => SemanticOutcome::Unresolved,
                _ => {
                    return Err(SelectedIntegrity("corrupt semantic call binding".into()).into());
                }
            };
            let anchor = SemanticAnchor {
                range: anchor_range,
                call_id: Some(call_id.clone()),
                type_role: false,
                direct: is_direct,
                constructor: is_constructor,
                outcome: if eligible_endpoints {
                    outcome
                } else {
                    SemanticOutcome::Boundary
                },
                basis_site,
                provenance_id,
                proof,
                metadata: binding_metadata,
            };
            by_call.insert(call_id, (row_key, Some(anchor)));
        }
        drop(cursor);
        if !type_references_only {
            architecture_alternative_endpoints(
                db,
                (&key, tuple, payload, historical),
                &bindings,
                &locate,
                &mut endpoint_documents,
                check,
            )?;
        }
        drop(bindings);
        let mut anchors: Vec<SemanticAnchor> = by_call
            .into_values()
            .filter_map(|(_, anchor)| anchor)
            .collect();
        // Resolved and external use-site references: the names a site spells.
        let mut cursor = references.query(params![
            payload,
            historical,
            key,
            tuple,
            type_references_only
        ])?;
        while let Some(row) = cursor.next()? {
            admit(&mut *check)?;
            // Import admits a declared internal target only on a `resolved` reference
            // (`semantic_evidence::resolution`), which this cursor always visits.
            if row.get_ref(10)?.as_str_or_null()? == Some("internal") {
                endpoint_documents.extend(locate(
                    row.get_ref(4)?.as_str_or_null()?,
                    row.get_ref(5)?.as_str_or_null()?,
                ));
            }
            let basis_freshness = pp.freshness(row.get(9)?)?;
            // What a read at the basis binds: a resolved internal target in this snapshot
            // (#934), from a proof that read admits: any not `stale` (#936).
            let basis_site = basis_freshness != sem::Freshness::Stale
                && row.get_ref(2)?.as_str()? == "resolved"
                && row.get_ref(3)?.as_blob_or_null()?.is_some()
                && locate(
                    row.get_ref(4)?.as_str_or_null()?,
                    row.get_ref(5)?.as_str_or_null()?,
                )
                .is_some();
            let outcome = match (
                row.get_ref(2)?.as_str()?,
                sid(row.get_ref(3)?.as_blob_or_null()?)?,
            ) {
                ("resolved", Some(target)) => match endpoint(
                    row.get_ref(4)?.as_str_or_null()?,
                    row.get_ref(5)?.as_str_or_null()?,
                )? {
                    Some(target_doc) => SemanticOutcome::Internal(target_doc, target),
                    None if historical => SemanticOutcome::Boundary,
                    None => continue,
                },
                ("ambiguous", _) if historical => SemanticOutcome::Ambiguous,
                ("unresolved", _) if historical => SemanticOutcome::Unresolved,
                ("external", _) => SemanticOutcome::External(None),
                _ => return Err(SelectedIntegrity("corrupt semantic reference".into()).into()),
            };
            let reference_ordinal: i64 = row.get(6)?;
            let (provenance_id, proof) = pp.proof(reference_ordinal)?;
            let mut reference_metadata =
                metadata(&pp, tuple, reference_ordinal, projection.as_ref())?;
            if historical {
                reference_metadata.insert(
                    "historicalResolution".into(),
                    json!(row.get::<_, String>(2)?),
                );
            }
            let mut eligible_endpoints = true;
            if historical {
                let mut targets = Vec::new();
                let mut external_targets = Vec::new();
                let mut alternatives = reference_endpoints.query(params![
                    payload,
                    row.get_ref(8)?.as_blob()?,
                    native
                ])?;
                while let Some(target) = alternatives.next()? {
                    // The declared endpoint is this reference's own row, admitted above (#934).
                    if target.get_ref(10)?.as_str()? != "declared" {
                        admit(&mut *check)?;
                    }
                    if target.get_ref(0)?.as_str_or_null()? == Some("internal") {
                        eligible_endpoints &= endpoint(
                            target.get_ref(1)?.as_str_or_null()?,
                            target.get_ref(2)?.as_str_or_null()?,
                        )?
                        .is_some();
                        targets.push(json!({"role":target.get::<_, String>(10)?,"kind":"internal","language":target.get::<_, String>(1)?,"path":target.get::<_, String>(2)?,"syntaxId":sid(target.get_ref(3)?.as_blob_or_null()?)?,"revisionId":target.get::<_, String>(4)?}));
                    } else if target.get_ref(0)?.as_str_or_null()? == Some("external") {
                        external_targets.push(json!({"role":target.get::<_, String>(10)?,"scheme":target.get::<_, String>(5)?,"symbol":target.get::<_, String>(6)?,"scope":target.get::<_, String>(7)?,"language":target.get::<_, Option<String>>(8)?,"path":target.get::<_, Option<String>>(9)?}));
                    }
                }
                reference_metadata.insert("historicalTargets".into(), json!(targets));
                reference_metadata
                    .insert("historicalExternalTargets".into(), json!(external_targets));
            }
            anchors.push(SemanticAnchor {
                range: range(row.get(0)?, row.get(1)?)?,
                call_id: None,
                type_role: row.get(7)?,
                direct: false,
                constructor: false,
                outcome: if eligible_endpoints {
                    outcome
                } else {
                    SemanticOutcome::Boundary
                },
                basis_site,
                provenance_id,
                proof,
                metadata: reference_metadata,
            });
        }
        drop(cursor);
        order_anchors(&mut anchors);
        let mut found = Vec::new();
        let mut cursor = relationships.query(params![
            payload,
            historical,
            key,
            tuple,
            native,
            type_references_only
        ])?;
        while let Some(row) = cursor.next()? {
            admit(&mut *check)?;
            // The cursor selects internal sources only.
            endpoint_documents.extend(locate(
                row.get_ref(7)?.as_str_or_null()?,
                row.get_ref(8)?.as_str_or_null()?,
            ));
            if row.get_ref(2)?.as_str()? == "internal" {
                endpoint_documents.extend(locate(
                    row.get_ref(4)?.as_str_or_null()?,
                    row.get_ref(5)?.as_str_or_null()?,
                ));
            }
            pp.freshness(row.get(16)?)?;
            let source = sid(row.get_ref(1)?.as_blob_or_null()?)?.context(SelectedIntegrity(
                "corrupt semantic type relationship".into(),
            ))?;
            let target = match (
                row.get_ref(2)?.as_str()?,
                sid(row.get_ref(3)?.as_blob_or_null()?)?,
            ) {
                ("internal", Some(target)) => endpoint(
                    row.get_ref(4)?.as_str_or_null()?,
                    row.get_ref(5)?.as_str_or_null()?,
                )?
                .map(|target_doc| (target_doc, target)),
                _ => None,
            };
            let relationship_ordinal: i64 = row.get(6)?;
            let (provenance_id, proof) = pp.proof(relationship_ordinal)?;
            let mut relationship_metadata =
                metadata(&pp, tuple, relationship_ordinal, projection.as_ref())?;
            let source_eligible = !historical
                || endpoint(
                    row.get_ref(7)?.as_str_or_null()?,
                    row.get_ref(8)?.as_str_or_null()?,
                )?
                .is_some();
            if historical {
                relationship_metadata.insert("historicalTargets".into(), json!([
                    {"kind":"internal","language":row.get::<_, String>(7)?,"path":row.get::<_, String>(8)?,"syntaxId":source,"revisionId":row.get::<_, String>(9)?},
                    {"kind":row.get::<_, String>(2)?,"language":row.get::<_, Option<String>>(4)?,"path":row.get::<_, Option<String>>(5)?,"syntaxId":sid(row.get_ref(3)?.as_blob_or_null()?)?,"revisionId":row.get::<_, Option<String>>(10)?}
                ]));
                if row.get_ref(2)?.as_str()? == "external" {
                    relationship_metadata.insert("historicalExternalTargets".into(), json!([{"scheme":row.get::<_, String>(11)?,"symbol":row.get::<_, String>(12)?,"scope":row.get::<_, String>(13)?,"language":row.get::<_, Option<String>>(14)?,"path":row.get::<_, Option<String>>(15)?}]));
                }
                relationship_metadata.insert(
                    "semanticBoundary".into(),
                    json!(
                        !source_eligible
                            || (row.get_ref(2)?.as_str()? == "internal" && target.is_none())
                    ),
                );
            }
            found.push(SemanticRelationship {
                kind: row.get(0)?,
                source_syntax_id: source,
                target: if source_eligible { target } else { None },
                provenance_id,
                proof,
                metadata: relationship_metadata,
            });
        }
        drop(cursor);
        let semantic = &mut documents[i].semantic;
        semantic.reading = Some(crate::architecture_inputs::SemanticReading {
            native,
            freshness: pp.freshness_values()?,
        });
        semantic.endpoint_documents = endpoint_documents;
        semantic.producer_id = Some(producer);
        semantic.complete = complete && !historical;
        semantic.boundary |= anchors
            .iter()
            .any(|a| a.outcome == SemanticOutcome::Boundary)
            || found
                .iter()
                .any(|r| r.metadata.get("semanticBoundary").as_deref() == Some(&json!(true)));
        semantic.anchors = anchors;
        semantic.relationships = found;
    }
    Ok(ArchitectureSemanticCounts {
        sources: documents
            .iter()
            .map(|document| document.key.clone())
            .zip(counts.into_inner())
            .collect(),
        global: SemanticReadCounts::default(),
    })
}

#[cfg(feature = "test-support")]
impl super::Store {
    /// Select payload sources while keeping every document available to locate/eligibility.
    #[doc(hidden)]
    pub fn architecture_semantic_selection_for_tests(
        &self,
        keys: Option<BTreeSet<DocumentKey>>,
        retained: BTreeMap<DocumentKey, crate::architecture_identity::SemanticReadCounts>,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<(
        crate::architecture_inputs::Snapshot,
        ArchitectureSemanticCounts,
    )> {
        let response = self.evidence_response()?;
        let (mut snapshot, _) =
            response.architecture_native_regions(None, &mut || Ok(()), &|_, _| {})?;
        let selection = match keys {
            Some(keys) => ArchitectureSemanticSources::Sources { keys, retained },
            None => ArchitectureSemanticSources::All,
        };
        let counts = response.architecture_semantic_for_sources(&mut snapshot, selection, check)?;
        response.finish((snapshot, counts))
    }

    /// Run the semantic part of the head's Architecture read with `check` alone (#1245). The
    /// documents come from its native read first, under a check that never stops it.
    #[doc(hidden)]
    pub fn architecture_semantic_with_check_for_tests(
        &self,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<()> {
        let response = self.evidence_response()?;
        let (mut snapshot, _) =
            response.architecture_native_regions(None, &mut || Ok(()), &|_, _| {})?;
        let selected = response.selected(None)?;
        architecture_semantic(&response.db, &selected.key, &mut snapshot.documents, check)?;
        response.finish(())
    }

    /// The semantic part of the head's Architecture read, with at most `metadata_limit` proof
    /// metadata and lookup dependency rows (#1247): each document's path and semantic inputs.
    #[doc(hidden)]
    pub fn architecture_semantic_for_tests(
        &self,
        metadata_limit: usize,
    ) -> Result<Vec<(String, crate::architecture_inputs::DocumentSemantic)>> {
        let response = self.evidence_response()?;
        let (mut snapshot, _) =
            response.architecture_native_regions(None, &mut || Ok(()), &|_, _| {})?;
        let selected = response.selected(None)?;
        architecture_semantic_within(
            &response.db,
            &selected.key,
            &mut snapshot.documents,
            &mut || Ok(()),
            metadata_limit,
        )?;
        response.finish(
            snapshot
                .documents
                .into_iter()
                .map(|document| (document.key.path, document.semantic))
                .collect(),
        )
    }
}

#[cfg(test)]
mod reimport_tests {
    use super::*;

    /// Two rejoined raw proofs, and two native revisions at which their minted provenance IDs
    /// order the other way round.
    fn crossing_revisions() -> ([sem::ProofIdentity; 2], [String; 2]) {
        let proofs = ["a", "b"].map(|raw| sem::ProofIdentity::Derived {
            raw: raw.repeat(64),
            kind: sem::EvidenceKind::SemanticReference,
        });
        let order =
            |native: &str| proofs[0].provenance_id(native) < proofs[1].provenance_id(native);
        let natives: Vec<_> = (0..64).map(|i| format!("revision:v2:{i:064}")).collect();
        let first = natives.iter().find(|native| order(native)).unwrap();
        let second = natives.iter().find(|native| !order(native)).unwrap();
        (proofs, [first.clone(), second.clone()])
    }

    /// #1310: anchors at the same range keep one order across native revisions that mint
    /// their provenance IDs in opposite orders; a call and a reference of one proof keep
    /// the call first.
    #[test]
    fn tied_anchors_follow_the_raw_proof_across_revisions() {
        use crate::architecture_inputs::{SemanticAnchor, SemanticOutcome};
        let (proofs, natives) = crossing_revisions();
        let anchor = |proof: &sem::ProofIdentity, native: &str, call: bool| SemanticAnchor {
            range: crate::native_records::Range { start: 3, end: 7 },
            call_id: call.then(|| "call".to_owned()),
            type_role: false,
            direct: call,
            constructor: false,
            outcome: SemanticOutcome::Unresolved,
            basis_site: false,
            provenance_id: proof.provenance_id(native),
            proof: proof.clone(),
            metadata: Default::default(),
        };
        let mut orders = Vec::new();
        for native in &natives {
            let mut anchors = vec![
                anchor(&proofs[1], native, true),
                anchor(&proofs[1], native, false),
                anchor(&proofs[0], native, false),
            ];
            order_anchors(&mut anchors);
            orders.push(
                anchors
                    .iter()
                    .map(|anchor| (anchor.proof.clone(), anchor.call_id.is_some()))
                    .collect::<Vec<_>>(),
            );
        }
        assert_eq!(
            orders[0],
            [
                (proofs[0].clone(), false),
                (proofs[1].clone(), true),
                (proofs[1].clone(), false)
            ]
        );
        assert_eq!(orders[0], orders[1]);
    }

    /// #1310: a call's rows the fact digest cannot separate are represented by the least
    /// stable proof identity, at any native revision; the digest still decides first.
    #[test]
    fn tied_representatives_follow_the_raw_proof_across_revisions() {
        let (proofs, natives) = crossing_revisions();
        let digest = Some("d".repeat(64));
        for native in &natives {
            let rows = [
                (false, digest.clone(), &proofs[1]),
                (false, digest.clone(), &proofs[0]),
            ];
            let least = rows
                .iter()
                .min_by_key(|(unresolved, digest, proof)| {
                    representative_key(*unresolved, digest.clone(), (*proof).clone())
                })
                .unwrap();
            assert_eq!(least.2, &proofs[0], "{native}");
            assert!(
                representative_key(false, Some("c".repeat(64)), proofs[1].clone())
                    < representative_key(false, digest.clone(), proofs[0].clone())
            );
            assert!(
                representative_key(false, digest.clone(), proofs[1].clone())
                    < representative_key(true, None, proofs[0].clone())
            );
        }
        assert_ne!(
            proofs[0].provenance_id(&natives[0]) < proofs[1].provenance_id(&natives[0]),
            proofs[0].provenance_id(&natives[1]) < proofs[1].provenance_id(&natives[1])
        );
    }

    #[test]
    fn architecture_derivation_preserves_complete_null_and_corrupt_shapes() {
        let proof = "a".repeat(64);
        let digest = "b".repeat(64);
        let derived = architecture_derived_from(
            Some(1),
            Some(proof.clone()),
            Some("occurrence".into()),
            Some(digest.clone()),
        )
        .unwrap();
        assert_eq!(
            derived,
            Some(sem::DerivedFrom {
                provenance_id: proof.clone(),
                record_kind: sem::RecordKind::Occurrence,
                fact_digest: digest.clone(),
            })
        );
        assert_eq!(
            serde_json::to_value(architecture_derived_from(None, None, None, None).unwrap())
                .unwrap(),
            serde_json::Value::Null
        );
        let error =
            architecture_derived_from(None, Some(proof), Some("occurrence".into()), Some(digest))
                .unwrap_err();
        assert!(error.is::<SelectedIntegrity>(), "{error:#}");
    }

    #[test]
    fn no_history_keeps_plain_unavailable_status_without_reimport() {
        let (_state, _root, store) = crate::store::selected_read_once_tests::published_store(1);
        let response = store.evidence_response().unwrap();
        let status = response.status().unwrap();
        assert!(status.semantic_languages.is_empty());
        assert_eq!(status.semantic_producer_id, None);
        assert_eq!(
            status.semantic_note.as_deref(),
            Some(engine::NO_PRODUCER_NOTE)
        );
        assert_eq!(status.stats.semantic_state, SemanticState::Unavailable);
        for tier in response.mcp_language_tiers().unwrap() {
            assert!(tier.reimport.is_none());
            assert!(tier.pending.is_none());
            assert!(!tier.semantic());
            assert_eq!(tier.freshness, "unavailable");
        }
    }

    #[test]
    fn retained_language_absent_from_native_is_reported_without_a_published_producer() {
        let (_state, _root, store) = crate::store::selected_read_once_tests::published_store(1);
        let pin = store.index_baseline().unwrap();
        let key = semantic_pin_key(pin);
        {
            let db = store.cache_write().unwrap();
            for (producer, reason) in [
                (
                    "z-producer",
                    "retained artifact no longer matches captured inputs",
                ),
                ("a-producer", "producer profile pin changed"),
            ] {
                db.execute(
                    "INSERT INTO semantic_reimport VALUES(?1,?2,'rust',?3)",
                    params![key, producer, reason],
                )
                .unwrap();
            }
        }
        let response = store.evidence_response().unwrap();
        let status = response.status().unwrap();
        assert_eq!(status.revision, pin);
        assert_eq!(status.semantic_producer_id, None);
        assert_eq!(status.stats.semantic_state, SemanticState::Unavailable);
        assert_eq!(
            status.stats.internal + status.stats.external + status.stats.ambiguous,
            0
        );
        assert_eq!(
            status
                .semantic_languages
                .iter()
                .map(|row| row.language.as_str())
                .collect::<Vec<_>>(),
            ["javascript", "rust"]
        );
        let javascript = &status.semantic_languages[0];
        assert!(javascript.reimport.is_none());
        assert_eq!(javascript.calls, 1);
        let rust = &status.semantic_languages[1];
        let expected = Some(crate::model::SemanticReimport::NeedsReimport {
            reason:
                "producer profile pin changed; retained artifact no longer matches captured inputs"
                    .into(),
        });
        assert_eq!(rust.reimport, expected);
        assert_eq!(rust.calls, 0);
        assert_eq!(rust.semantic_producer_id, None);
        assert_eq!(rust.semantic_state, SemanticState::Unavailable);
        assert!(rust.coverage.is_none());
        let tiers = response.mcp_language_tiers().unwrap();
        assert_eq!(tiers[1].reimport, expected);
        assert!(!tiers[1].semantic());
        assert_eq!(tiers[1].producer_id, None);
        assert_eq!(tiers[1].freshness, "unavailable");
        assert_eq!(tiers[1].counts, [0; 5]);
        assert!(tiers[3].reimport.is_none());
        let Some(crate::model::SemanticReimport::NeedsReimport { reason }) = expected else {
            unreachable!()
        };
        assert_eq!(
            tiers[1].pending,
            Some(LanguagePending {
                status: crate::model::SemanticStatus::NeedsReimport,
                reason
            })
        );
        assert!(tiers[3].pending.is_none());
    }

    fn document(status: crate::model::SemanticStatus) -> crate::model::DocumentSemanticStatus {
        let pin = crate::model::IndexPin {
            index_generation: uuid::Uuid::nil(),
            index_revision: 1,
        };
        crate::model::DocumentSemanticStatus {
            producer_id: "p".into(),
            language: "rust".into(),
            path: "src/lib.rs".into(),
            projection: crate::model::SemanticProjection {
                current_pin: pin,
                semantic_basis_pin: pin,
                basis_native_revision_id: "r".into(),
                semantic_status: status,
            },
        }
    }

    /// #660: a re-import reason wins, then a document that needs re-import, then one that
    /// is catching up; an older basis alone is not pending.
    #[test]
    fn language_pending_follows_reimport_then_required_then_pending() {
        use crate::model::SemanticStatus::{CatchingUp, NeedsReimport, OlderBasis};
        let mut tier = LanguageTier::default();
        assert_eq!(language_pending(&tier), None);
        tier.documents = vec![document(OlderBasis)];
        assert_eq!(language_pending(&tier), None);
        tier.documents.push(document(CatchingUp));
        let pending = language_pending(&tier).unwrap();
        assert_eq!(
            (pending.status, pending.reason.as_str()),
            (CatchingUp, "re-import pending")
        );
        tier.documents.push(document(NeedsReimport));
        let required = language_pending(&tier).unwrap();
        assert_eq!(
            (required.status, required.reason.as_str()),
            (NeedsReimport, "re-import required")
        );
        tier.reimport = Some(crate::model::SemanticReimport::NeedsReimport {
            reason: "producer profile pin changed".into(),
        });
        let reimport = language_pending(&tier).unwrap();
        assert_eq!(
            (reimport.status, reimport.reason.as_str()),
            (NeedsReimport, "producer profile pin changed")
        );
    }

    /// #660 rule 1 relabels only `NeedsReimport` documents; rule 2 sets the reason and
    /// leaves the documents; rule 1 wins when both name the language.
    #[test]
    fn auto_run_labels_relabel_only_needs_reimport_documents() {
        use crate::model::SemanticStatus::{CatchingUp, NeedsReimport, OlderBasis};
        let mut documents = vec![
            document(NeedsReimport),
            document(OlderBasis),
            document(CatchingUp),
            document(NeedsReimport),
        ];
        let mut reimport = None;
        let mut labels = AutoRunLabels::default();
        assert_eq!(
            apply_auto_run_labels("rust", &mut documents, &mut reimport, &labels),
            None
        );
        labels.catching_up.insert("rust".into());
        labels
            .failed
            .insert("rust".into(), "automatic re-run failed: x".into());
        let pending = apply_auto_run_labels("rust", &mut documents, &mut reimport, &labels);
        assert_eq!(
            pending,
            Some(LanguagePending {
                status: CatchingUp,
                reason: "producer re-run scheduled".into()
            })
        );
        let statuses: Vec<_> = documents
            .iter()
            .map(|d| d.projection.semantic_status)
            .collect();
        assert_eq!(statuses, [CatchingUp, OlderBasis, CatchingUp, CatchingUp]);
        assert_eq!(reimport, None);
        assert_eq!(
            apply_auto_run_labels("java", &mut documents, &mut reimport, &labels),
            None
        );

        labels.catching_up.clear();
        let mut documents = vec![document(NeedsReimport), document(CatchingUp)];
        let pending = apply_auto_run_labels("rust", &mut documents, &mut reimport, &labels);
        assert_eq!(
            pending,
            Some(LanguagePending {
                status: NeedsReimport,
                reason: "automatic re-run failed: x".into()
            })
        );
        let statuses: Vec<_> = documents
            .iter()
            .map(|d| d.projection.semantic_status)
            .collect();
        assert_eq!(statuses, [NeedsReimport, CatchingUp]);
        assert_eq!(
            reimport,
            Some(crate::model::SemanticReimport::NeedsReimport {
                reason: "automatic re-run failed: x".into()
            })
        );
    }
}

#[cfg(test)]
mod mcp_languages_tests {
    #[test]
    fn mcp_languages_are_the_five_language_rows_in_contract_order() {
        assert_eq!(
            super::MCP_LANGUAGES,
            ["java", "rust", "python", "javascript", "typescript"]
        );
        assert_eq!(
            super::MCP_LANGUAGES,
            crate::semantic_records::LANGUAGE_ORDER
        );
    }

    /// #780: each stored failure diagnostic and recorded partial reason has its typed code,
    /// in the #520 summary's buckets; anything else is `other` or `unrecorded`.
    #[test]
    fn coverage_document_reason_codes() {
        use super::{failed_reason, partial_reasons};
        for (diagnostic, code) in [
            (Some("excluded_failed_by_producer"), "notInProducerOutput"),
            (
                Some("unmeasurable_source_anchor"),
                "unmeasurableSourceAnchor",
            ),
            (
                Some("selected raw capture unavailable: batch 3 missing"),
                "rawCaptureUnavailable",
            ),
            (Some("Failed fixture"), "other"),
            (None, "other"),
        ] {
            assert_eq!(failed_reason(diagnostic), code, "{diagnostic:?}");
        }
        assert_eq!(partial_reasons([None; 4]), ["unrecorded"]);
        assert_eq!(partial_reasons([Some(false); 4]), ["unrecorded"]);
        assert_eq!(
            partial_reasons([Some(true), Some(false), Some(false), Some(false)]),
            ["nativeGaps"]
        );
        assert_eq!(
            partial_reasons([Some(false), Some(true), Some(true), Some(true)]),
            ["capped", "omitted", "capturedDiagnostics"]
        );
    }
}

#[cfg(test)]
mod site_tests {
    use super::*;

    /// A binding of call `call` (none for `None`) with `resolution`.
    fn binding(call: Option<&str>, resolution: sem::Resolution) -> sem::CallBinding {
        sem::CallBinding {
            call_id: call.map(str::to_owned),
            join: sem::Join {
                anchor: sem::MeasuredAnchor {
                    document: DocumentKey {
                        source_set_id: "set".into(),
                        language: "rust".into(),
                        path: "a.rs".into(),
                    },
                    revision_id: "r".into(),
                    content_hash: "a".repeat(64),
                    range: crate::native_records::Range { start: 0, end: 1 },
                    kind: sem::JoinKind::Callee,
                },
                status: sem::JoinStatus::Exact,
                candidate_ids: vec![],
                diagnostic: None,
            },
            resolution,
            declared_target: None,
            candidates: vec![],
            dispatch: sem::Dispatch::Direct,
            possible_dispatch: vec![],
            possible_dispatch_complete: false,
            stale_target: None,
            provenance_id: "p".into(),
        }
    }

    /// #1637: publication counts each joined call once, bound when any of its rows names a
    /// target and unresolved when none does; a row that joined no call counts nothing.
    #[test]
    fn call_sites_count_each_joined_call_once() {
        use sem::Resolution::{Ambiguous, External, Resolved, Unresolved};
        let rows = [
            binding(Some("one"), Unresolved),
            binding(Some("one"), Resolved),
            binding(Some("two"), Unresolved),
            binding(Some("two"), Unresolved),
            binding(Some("three"), External),
            binding(Some("four"), Ambiguous),
            binding(Some("four"), Ambiguous),
            binding(None, Resolved),
        ];
        assert_eq!(call_sites(&rows), [3, 1]);
        assert_eq!(call_sites(&rows[2..4]), [0, 1]);
        assert_eq!(call_sites(&rows[7..]), [0, 0]);
        assert_eq!(call_sites(&[]), [0, 0]);
    }

    /// #1637: reads sum the stored counts of the selected complete and partial tuples'
    /// payloads, and the partial tuples' recorded skips by gap kind (on the payload or, for a
    /// payload-less tuple, on the tuple); unselected and failed tuples count nothing. One
    /// document is a point lookup on the tuple key.
    #[test]
    fn site_counts_sum_the_selected_tuples() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(CACHE_SCHEMA_V71).unwrap();
        db.pragma_update(None, "foreign_keys", "OFF").unwrap();
        for (tuple, path, selected, state, bound, unresolved) in [
            (1, "a.rs", 1, "complete", 3, 1),
            (2, "b.rs", 1, "partial", 5, 2),
            (3, "c.rs", 0, "omitted", 7, 0),
            (4, "d.rs", 1, "failed", 11, 0),
            (5, "e.rs", 1, "partial", 0, 0),
        ] {
            db.execute(
                "INSERT INTO semantic_payloads(payload_id,producer_id,producer_version,language,path,version_id,bound_calls,unresolved_calls) VALUES(?1,'p','1','rust',?2,'v',?3,?4)",
                params![tuple, path, bound, unresolved],
            )
            .unwrap();
            db.execute(
                "INSERT INTO semantic_coverage VALUES(?1,'r','p','1','rust',?2,1,?3,?4,NULL,?1)",
                params![tuple, path, selected, state],
            )
            .unwrap();
        }
        db.execute("INSERT INTO semantic_coverage_reasons(payload_id,tuple_id,macro_invocation,attribute_item,macro_definition,other,capped,omitted,captured_diagnostics) VALUES(2,NULL,4,1,0,0,0,0,0)", []).unwrap();
        db.execute("INSERT INTO semantic_coverage_reasons(payload_id,tuple_id,macro_invocation,attribute_item,macro_definition,other,capped,omitted,captured_diagnostics) VALUES(NULL,5,0,0,2,3,0,0,0)", []).unwrap();
        let counts = |calls: [u64; 2], skips: [u64; 4]| SiteCounts {
            calls,
            producer_calls: 0,
            skips,
        };
        assert_eq!(
            language_site_counts(&db, "r", "p", "rust").unwrap(),
            counts([8, 3], [4, 1, 2, 3])
        );
        assert_eq!(
            document_site_counts(&db, "r", "p", "rust", "b.rs").unwrap(),
            counts([5, 2], [4, 1, 0, 0])
        );
        assert_eq!(
            document_site_counts(&db, "r", "p", "rust", "c.rs").unwrap(),
            SiteCounts::default()
        );
        assert_eq!(
            language_site_counts(&db, "r", "q", "rust").unwrap(),
            SiteCounts::default()
        );
        // #2065: a later revision reads `a.rs` and `b.rs` as they are at `r`; `e.rs` is pending
        // there, `gone.rs` is not in it and `d.rs` counts nothing.
        for (path, pending, present) in [
            ("a.rs", 0, true),
            ("b.rs", 0, true),
            ("d.rs", 0, true),
            ("e.rs", 1, true),
            ("gone.rs", 0, false),
        ] {
            db.execute(
                "INSERT INTO semantic_projection_documents VALUES('later','p','rust',?1,?2)",
                params![path, pending],
            )
            .unwrap();
            if present {
                db.execute("INSERT INTO revision_documents VALUES('later','rust',?1,1,1,NULL,NULL,1,1,'complete',NULL,(SELECT count(*) FROM revision_documents),1,NULL)", [path]).unwrap();
            }
        }
        db.execute("INSERT INTO semantic_payloads(payload_id,producer_id,producer_version,language,path,version_id,bound_calls,unresolved_calls) VALUES(6,'p','1','rust','gone.rs','v',13,0)", []).unwrap();
        db.execute("INSERT INTO semantic_coverage VALUES(6,'r','p','1','rust','gone.rs',1,1,'complete',NULL,6)", []).unwrap();
        let mut each = SiteCounts::default();
        for path in ["a.rs", "b.rs", "d.rs"] {
            each.add(document_site_counts(&db, "r", "p", "rust", path).unwrap())
                .unwrap();
        }
        assert_eq!(each, counts([8, 3], [4, 1, 0, 0]));
        assert_eq!(
            inherited_site_counts(&db, "r", "later", "p", "rust").unwrap(),
            each
        );
        // One document searches the whole tuple key, never the language's range.
        let plan: Vec<String> = db
            .prepare(&format!("EXPLAIN QUERY PLAN {SITE_COUNTS} AND c.path=?4"))
            .unwrap()
            .query_map(params!["r", "p", "rust", "b.rs"], |row| row.get(3))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert!(
            plan.iter().any(|step| step.contains("SEARCH c USING INDEX")
                && step.contains("language=? AND path=?")),
            "{plan:?}"
        );
    }

    /// #2065: each document's counts are checked before they are added, so an invalid one fails
    /// as it does when the documents are read one by one, also when the sum would be valid.
    #[test]
    fn an_invalid_inherited_count_fails_whatever_the_others_are() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(CACHE_SCHEMA_V71).unwrap();
        db.pragma_update(None, "foreign_keys", "OFF").unwrap();
        db.pragma_update(None, "ignore_check_constraints", "ON")
            .unwrap();
        // `r` holds `a.rs` and `b.rs`, which `later` reads there; `later` has its own `c.rs`.
        for (at, revision, path) in [(1, "r", "a.rs"), (2, "r", "b.rs"), (3, "later", "c.rs")] {
            db.execute("INSERT INTO semantic_payloads(payload_id,producer_id,producer_version,language,path,version_id) VALUES(?1,'p','1','rust',?2,'v')", params![at, path]).unwrap();
            db.execute("INSERT INTO semantic_coverage VALUES(?1,?2,'p','1','rust',?3,1,1,'partial','x',?1)", params![at, revision, path]).unwrap();
            db.execute("INSERT INTO semantic_coverage_reasons(payload_id,tuple_id,macro_invocation,attribute_item,macro_definition,other,capped,omitted,captured_diagnostics) VALUES(?1,NULL,0,0,0,0,0,0,0)", [at]).unwrap();
            db.execute("INSERT INTO revision_documents VALUES('later','rust',?1,?2,1,NULL,NULL,1,1,'complete',NULL,?2,1,NULL)", params![path, at]).unwrap();
            if revision == "r" {
                db.execute(
                    "INSERT INTO semantic_projection_documents VALUES('later','p','rust',?1,0)",
                    [path],
                )
                .unwrap();
            }
        }
        let head = || language_site_counts(&db, "later", "p", "rust");
        let each = || -> Result<SiteCounts> {
            let mut sum = head()?;
            for path in ["a.rs", "b.rs"] {
                sum.add(document_site_counts(&db, "r", "p", "rust", path)?)?;
            }
            Ok(sum)
        };
        let together = || -> Result<SiteCounts> {
            let mut sum = head()?;
            sum.add(inherited_site_counts(&db, "r", "later", "p", "rust")?)?;
            Ok(sum)
        };
        let past = (MAX_SITE_COUNT + 1).to_string();
        let max = MAX_SITE_COUNT.to_string();
        for (table, column) in [
            ("semantic_payloads", "bound_calls"),
            ("semantic_payloads", "unresolved_calls"),
            ("semantic_payloads", "producer_calls"),
            ("semantic_coverage_reasons", "macro_invocation"),
            ("semantic_coverage_reasons", "attribute_item"),
            ("semantic_coverage_reasons", "macro_definition"),
            ("semantic_coverage_reasons", "other"),
        ] {
            for (values, valid) in [
                (["1", "2", "3"], true),
                (["0", "0", max.as_str()], true),
                // Two inherited documents that make up for each other.
                (["-1", "2", "0"], false),
                (["2", "-1", "0"], false),
                (["0.5", "0.5", "0"], false),
                (["'-1'", "2", "0"], false),
                (["x'2d31'", "2", "0"], false),
                // An inherited and a fresh one.
                (["-1", "0", "2"], false),
                (["2", "0", "-1"], false),
                (["0.5", "0", "0.5"], false),
                // Too large alone and together.
                ([past.as_str(), "-1", "0"], false),
                ([max.as_str(), "1", "0"], false),
                ([max.as_str(), "0", "1"], false),
                // Text that is no number counts as zero in SQLite, in both readings.
                (["'x'", "2", "0"], true),
            ] {
                for (at, value) in (1..).zip(values) {
                    db.execute(
                        &format!("UPDATE {table} SET {column}={value} WHERE payload_id=?1"),
                        [at],
                    )
                    .unwrap();
                }
                match (each(), together()) {
                    (Ok(old), Ok(new)) => {
                        assert!(valid, "{column} {values:?}: {new:?}");
                        assert_eq!(new, old, "{column} {values:?}");
                    }
                    (Err(old), Err(new)) => {
                        assert!(!valid, "{column} {values:?}: {new:#}");
                        assert!(new.is::<SelectedIntegrity>(), "{new:#}");
                        assert_eq!(new.to_string(), old.to_string());
                    }
                    (old, new) => panic!("{column} {values:?}: {old:?} became {new:?}"),
                }
            }
            db.execute(&format!("UPDATE {table} SET {column}=0"), [])
                .unwrap();
        }
        let plan: Vec<String> = db
            .prepare(&format!(
                "EXPLAIN QUERY PLAN {SITE_COUNTS} {INHERITED_BY_DOCUMENT}"
            ))
            .unwrap()
            .query_map(params!["r", "p", "rust", "later"], |row| row.get(3))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert!(
            !plan.iter().any(|step| step.contains("TEMP B-TREE")),
            "{plan:?}"
        );
    }

    /// #1637: the summary partitions the measured calls, and stored counts that bind more
    /// calls than were measured, or overflow, are typed selected corruption.
    #[test]
    fn site_summary_partitions_measured_calls_or_fails_typed() {
        use crate::model::{GapOccurrences, SiteSummary};
        let counts = SiteCounts {
            calls: [6, 1],
            skips: [7, 2, 1, 0],
            producer_calls: 5,
        };
        assert_eq!(
            counts.summary(10).unwrap(),
            SiteSummary {
                bound: 6,
                unresolved: 1,
                no_evidence: 3,
                producer_calls: 5,
                opaque_skips: GapOccurrences {
                    macro_invocation: 7,
                    attribute_item: 2,
                    macro_definition: 1,
                    other: 0,
                },
            }
        );
        assert_eq!(counts.summary(7).unwrap().no_evidence, 0);
        assert_eq!(
            serde_json::to_value(SiteCounts::default().summary(4).unwrap()).unwrap(),
            json!({"bound":0,"unresolved":0,"noEvidence":4,"producerCalls":0,"opaqueSkips":{"macroInvocation":0,
                "attributeItem":0,"macroDefinition":0,"other":0}})
        );
        let error = counts.summary(6).unwrap_err();
        assert!(error.is::<SelectedIntegrity>(), "{error:#}");
        assert!(
            error.to_string().contains("exceed the measured calls"),
            "{error:#}"
        );
        // Every combined count stays a wire `UInt`: the maximum plus zero passes, the maximum
        // plus one across two selections fails typed, for each count.
        const MAX: u64 = MAX_SITE_COUNT;
        for index in 0..7 {
            let at = |value: u64| {
                let mut counts = SiteCounts::default();
                if index < 2 {
                    counts.calls[index] = value;
                } else if index == 6 {
                    counts.producer_calls = value;
                } else {
                    counts.skips[index - 2] = value;
                }
                counts
            };
            let mut head = at(MAX);
            head.add(at(0)).unwrap();
            assert_eq!(head, at(MAX), "{index}");
            assert!(head.summary(MAX).is_ok(), "{index}");
            let mut head = at(1);
            let error = head.add(at(MAX)).unwrap_err();
            assert!(error.is::<SelectedIntegrity>(), "{index}: {error:#}");
            assert!(error.to_string().contains("out of range"), "{error:#}");
            let error = at(MAX + 1).summary(MAX + 1).unwrap_err();
            assert!(error.is::<SelectedIntegrity>(), "{index}: {error:#}");
        }
        let mut huge = SiteCounts::default();
        let unbounded = SiteCounts {
            calls: [u64::MAX, 0],
            producer_calls: 0,
            skips: [0; 4],
        };
        assert!(huge.add(unbounded).unwrap_err().is::<SelectedIntegrity>());
    }

    /// #1637: stored counts whose SQL sum would overflow a 64-bit integer, each within the
    /// schema's bound, are typed selected corruption on every read that totals them, not a raw
    /// SQL error that would skip the rebuild.
    #[test]
    fn overflowing_count_totals_fail_typed() {
        const MAX: i64 = 9_007_199_254_740_991;
        const ROWS: i64 = 1_025;
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(CACHE_SCHEMA_V71).unwrap();
        db.pragma_update(None, "foreign_keys", "OFF").unwrap();
        for row in 1..=ROWS {
            let path = format!("f{row}.rs");
            db.execute(
                "INSERT INTO document_versions(vid,id,language,path,content_hash,extraction_context,producer_id,producer_version,byte_length,source_bytes,native_witness,call_count) VALUES(?1,?2,'rust',?3,?4,?4,'native','1',0,x'',?4,?5)",
                params![row, format!("v{row}"), path, "a".repeat(64), MAX],
            )
            .unwrap();
            db.execute(
                "INSERT INTO revision_documents VALUES('r','rust',?1,?2,1,NULL,NULL,1,1,'complete',NULL,?2,1,NULL)",
                params![path, row],
            )
            .unwrap();
            db.execute(
                "INSERT INTO semantic_payloads(payload_id,producer_id,producer_version,language,path,version_id,bound_calls,unresolved_calls) VALUES(?1,'p','1','rust',?2,'v',?3,0)",
                params![row, path, MAX],
            )
            .unwrap();
            db.execute(
                "INSERT INTO semantic_coverage VALUES(?1,'r','p','1','rust',?2,1,1,'partial','unsupported_native_gap',?1)",
                params![row, path],
            )
            .unwrap();
            db.execute(
                "INSERT INTO semantic_coverage_reasons(payload_id,tuple_id,macro_invocation,attribute_item,macro_definition,other,capped,omitted,captured_diagnostics) VALUES(?1,NULL,?2,0,0,0,0,0,0)",
                params![row, MAX],
            )
            .unwrap();
        }
        // SQLite's integer sum of these rows overflows.
        for (table, column) in [
            ("document_versions", "call_count"),
            ("semantic_payloads", "bound_calls"),
            ("semantic_coverage_reasons", "macro_invocation"),
        ] {
            assert!(
                db.query_row(&format!("SELECT sum({column}) FROM {table}"), [], |row| {
                    row.get::<_, i64>(0)
                })
                .is_err(),
                "{table}"
            );
        }
        let typed = |error: anyhow::Error| {
            assert!(error.is::<SelectedIntegrity>(), "{error:#}");
            assert!(error.to_string().contains("out of range"), "{error:#}");
        };
        typed(measured_calls(&db, "r").unwrap_err());
        typed(language_site_counts(&db, "r", "p", "rust").unwrap_err());
        typed(coverage_summary(&db, "r", "p", "rust").unwrap_err());
        // One document's counts stay in range.
        assert_eq!(
            document_site_counts(&db, "r", "p", "rust", "f1.rs").unwrap(),
            SiteCounts {
                calls: [MAX as u64, 0],
                producer_calls: 0,
                skips: [MAX as u64, 0, 0, 0],
            }
        );
        for (total, valid) in [
            (0.0, true),
            (9_007_199_254_740_991.0, true),
            (-1.0, false),
            (0.5, false),
            (9_007_199_254_740_992.0, false),
            (f64::INFINITY, false),
        ] {
            assert_eq!(stored_total(total).is_ok(), valid, "{total}");
        }
    }

    /// #1637: measured calls sum the stored per-version counts of the revision's documents,
    /// per language; another revision's versions do not count.
    #[test]
    fn measured_calls_sum_each_language_at_the_revision() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(CACHE_SCHEMA_V71).unwrap();
        db.pragma_update(None, "foreign_keys", "OFF").unwrap();
        for (ordinal, (revision, language, path, vid, calls)) in [
            ("r", "rust", "a.rs", 1, 2),
            ("r", "rust", "b.rs", 2, 1),
            ("r", "javascript", "c.js", 3, 0),
            ("old", "rust", "a.rs", 4, 5),
        ]
        .into_iter()
        .enumerate()
        {
            db.execute(
                "INSERT INTO document_versions(vid,id,language,path,content_hash,extraction_context,producer_id,producer_version,byte_length,source_bytes,native_witness,call_count) VALUES(?1,?2,?3,?4,?5,?5,'native','1',0,x'',?5,?6)",
                params![vid, format!("v{vid}"), language, path, vid.to_string().repeat(64), calls],
            )
            .unwrap();
            db.execute(
                "INSERT INTO revision_documents VALUES(?1,?2,?3,?4,1,NULL,NULL,1,1,'complete',NULL,?5,1,NULL)",
                params![revision, language, path, vid, ordinal as i64],
            )
            .unwrap();
        }
        assert_eq!(
            measured_calls(&db, "r").unwrap(),
            BTreeMap::from([("javascript".to_owned(), 0), ("rust".to_owned(), 3)])
        );
    }
}

#[cfg(test)]
mod resident_fallback_tests {
    use super::*;
    use crate::batch_descriptor::ResidentFallback;

    /// #1840: the selected batch's own cause, none without one, and a descriptor that can't be
    /// read as the typed corruption that schedules a rebuild.
    #[test]
    fn the_selected_batchs_fallback_is_read_or_typed_corruption() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(
            "CREATE TABLE semantic_raw_batches(batch_id INTEGER PRIMARY KEY,descriptor_bytes BLOB NOT NULL);
             CREATE TABLE semantic_revision_raw_selections(revision_id TEXT,producer_id TEXT,batch_id INTEGER);
             INSERT INTO semantic_revision_raw_selections VALUES('r','rust-analyzer',1);",
        )
        .unwrap();
        let read = |descriptor: &str| {
            db.execute(
                "INSERT OR REPLACE INTO semantic_raw_batches VALUES(1,?1)",
                params![descriptor.as_bytes()],
            )
            .unwrap();
            resident_fallback(&db, "r", "rust-analyzer")
        };
        for none in [
            r#"{"generation":null}"#,
            r#"{"generation":{"origin":"trellisRun"}}"#,
        ] {
            assert_eq!(read(none).unwrap(), None);
        }
        let recorded = r#"{"generation":{"residentFallback":"memoryLimit"}}"#;
        assert_eq!(read(recorded).unwrap(), Some(ResidentFallback::MemoryLimit));
        assert_eq!(resident_fallback(&db, "r", "pyrefly").unwrap(), None);
        assert_eq!(
            resident_fallback(&db, "old", "rust-analyzer").unwrap(),
            None
        );
        for corrupt in [
            "",
            r#"{"generation":"#,
            r#"{"generation":{"residentFallback":"other"}}"#,
        ] {
            let error = read(corrupt).unwrap_err();
            assert!(error.is::<SelectedIntegrity>(), "{corrupt}: {error:#}");
        }
    }
}

/// #2065: [`document_projections`] against [`native_first::semantic_projection_for`] for each
/// document.
#[cfg(test)]
mod projection_tests {
    use super::*;

    fn pin(revision: u64) -> IndexPin {
        IndexPin {
            index_generation: uuid::Uuid::parse_str("11111111-1111-4111-8111-111111111111")
                .unwrap(),
            index_revision: revision,
        }
    }

    /// Revision 2 reads its documents from revision 1: `a.js` and `d.js` as they are there, `b.js`
    /// and `c.js` pending, and `more` others.
    fn fixture(more: i64) -> Connection {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(CACHE_SCHEMA_V71).unwrap();
        db.pragma_update(None, "foreign_keys", "OFF").unwrap();
        db.pragma_update(None, "ignore_check_constraints", "ON")
            .unwrap();
        db.execute("INSERT INTO semantic_producers VALUES('producer','1','h','semantic','utf8','executable')", []).unwrap();
        db.execute(
            "INSERT INTO semantic_producer_languages VALUES('producer','1','javascript',0)",
            [],
        )
        .unwrap();
        let [old, new] = [1, 2].map(|revision| semantic_pin_key(pin(revision)));
        for (at, key) in [(1, &old), (2, &new)] {
            db.execute("INSERT INTO native_revisions VALUES(?1,'source-set','a','a','a',?2,'[]','[]','{}','[]','[]',NULL,'[]',0,'{}','[]',?3)", params![key, format!("native-{at}"), at]).unwrap();
            db.execute("INSERT INTO semantic_revision_producers(revision_id,id,version,context_mode) VALUES(?1,'producer','1','fullCaptured')", [key]).unwrap();
        }
        db.execute(
            "INSERT INTO semantic_revision_raw_selections VALUES(?1,'producer',1,?1,NULL,NULL,0)",
            [&new],
        )
        .unwrap();
        db.execute(
            "INSERT INTO semantic_projection_origins VALUES(?1,'producer',?2)",
            [&new, &old],
        )
        .unwrap();
        let named = [("a.js", 0), ("b.js", 1), ("c.js", 1), ("d.js", 0)]
            .map(|(path, pending)| (path.to_owned(), pending));
        let others = (0..more).map(|at| (format!("more{at}.js"), 0));
        for (at, (path, pending)) in (1_i64..).zip(named.into_iter().chain(others)) {
            for key in [&old, &new] {
                db.execute("INSERT INTO revision_documents VALUES(?1,'javascript',?2,?3,1,NULL,NULL,1,1,'complete',NULL,?3,1,NULL)", params![key, path, at]).unwrap();
            }
            db.execute("INSERT INTO semantic_coverage VALUES(?1,?2,'producer','1','javascript',?3,1,1,'complete',NULL,?1)", params![at, old, path]).unwrap();
            db.execute("INSERT INTO semantic_projection_documents VALUES(?1,'producer','javascript',?2,?3)", params![new, path, pending]).unwrap();
        }
        db
    }

    fn selection(producer: &str) -> ProducerSelection {
        ProducerSelection {
            explicit: Some((
                producer.to_owned(),
                BTreeSet::from(["javascript".to_owned()]),
            )),
            defaults: DefaultProducers::default(),
        }
    }

    /// The previous reading, document by document, kept as the oracle.
    fn by_document(db: &Connection, revision: u64, producer: &str) -> Result<Vec<String>> {
        let paths = db
            .prepare(
                "SELECT path FROM revision_documents WHERE revision_id=?1 ORDER BY language,path",
            )?
            .query_map([semantic_pin_key(pin(revision))], |row| {
                row.get::<_, String>(0)
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        assert!(!paths.is_empty());
        let mut found = Vec::new();
        for path in paths {
            let Some(projection) = native_first::semantic_projection_for(
                db,
                pin(revision),
                producer,
                "javascript",
                &path,
            )?
            else {
                continue;
            };
            let coverage: Option<(bool, String)> = db.query_row(
                "SELECT selected,state FROM semantic_coverage WHERE revision_id=?1 AND producer_id=?2 AND language='javascript' AND path=?3",
                params![semantic_pin_key(projection.semantic_basis_pin), producer, path],
                |row| Ok((row.get(0)?, row.get(1)?)),
            ).optional()?;
            found.push(format!(
                "{producer} javascript {path} {projection:?} {coverage:?}"
            ));
        }
        Ok(found)
    }

    /// How many documents both readings find, or the error that both end with.
    fn compare(
        db: &Connection,
        revision: u64,
        producer: &str,
    ) -> std::result::Result<usize, String> {
        let all = document_projections(db, pin(revision), &selection(producer)).map(|all| {
            all.iter()
                .map(|(d, coverage)| {
                    format!(
                        "{} {} {} {:?} {coverage:?}",
                        d.producer_id, d.language, d.path, d.projection
                    )
                })
                .collect::<Vec<_>>()
        });
        match (by_document(db, revision, producer), all) {
            (Ok(old), Ok(new)) => {
                assert_eq!(new, old);
                Ok(new.len())
            }
            (Err(old), Err(new)) => {
                assert!(new.is::<SelectedIntegrity>(), "{new:#}");
                assert_eq!(new.to_string(), old.to_string());
                Err(new.to_string())
            }
            (old, new) => panic!("{old:?} became {new:?}"),
        }
    }

    #[test]
    fn a_revisions_projections_match_each_documents_own() {
        const BASIS: &str = "'producer','1','h','h','javascript','s','n','h','h','h','h')";
        let basis =
            |payload: i64| format!("INSERT INTO semantic_basis VALUES({payload},{payload},{BASIS}");
        for (change, expected) in [
            (String::new(), Ok(4)),
            ("DELETE FROM semantic_revision_raw_selections".into(), Ok(4)),
            ("UPDATE semantic_projection_documents SET pending=1-pending".into(), Ok(4)),
            ("UPDATE semantic_projection_documents SET pending=1".into(), Ok(4)),
            ("DELETE FROM semantic_coverage WHERE path='a.js'".into(), Ok(4)),
            ("DELETE FROM semantic_coverage WHERE path='d.js'".into(), Ok(4)),
            ("DELETE FROM semantic_coverage".into(), Ok(4)),
            ("UPDATE semantic_coverage SET selected=0,state='omitted',diagnostic='x' WHERE path='d.js'".into(), Ok(4)),
            ("UPDATE semantic_coverage SET state='partial',diagnostic='x',payload_id=NULL WHERE path='d.js'".into(), Ok(4)),
            ("DELETE FROM semantic_projection_origins".into(), Ok(0)),
            ("DELETE FROM semantic_projection_documents WHERE path='a.js'".into(), Err("disposition missing")),
            ("DELETE FROM semantic_projection_documents WHERE path='d.js'".into(), Err("disposition missing")),
            ("DELETE FROM native_revisions WHERE id LIKE '%:1'".into(), Err("disposition missing")),
            ("DELETE FROM semantic_revision_producers WHERE revision_id LIKE '%:1'".into(), Err("producer missing")),
            (basis(1), Err("association missing")),
            (basis(3), Err("association missing")),
            (basis(4), Err("association missing")),
        ] {
            let db = fixture(0);
            assert_eq!(compare(&db, 1, "producer"), Ok(0));
            if !change.is_empty() {
                assert!(db.execute(&change, []).unwrap() >= 1, "{change}");
            }
            match (compare(&db, 2, "producer"), expected) {
                (Ok(found), Ok(expected)) => assert_eq!(found, expected, "{change}"),
                (Err(error), Err(expected)) => assert!(error.contains(expected), "{change}: {error}"),
                (found, _) => panic!("{change}: {found:?}"),
            }
            assert_eq!(compare(&db, 2, "another"), Ok(0), "{change}");
            // A producer that does not cover the language owes its documents nothing.
            db.execute("DELETE FROM semantic_producer_languages", []).unwrap();
            let _ = compare(&db, 2, "producer");
        }
        // The first documents lack coverage; the producer is still checked for the last.
        let db = fixture(0);
        db.execute("DELETE FROM semantic_coverage WHERE path<>'d.js'", [])
            .unwrap();
        db.execute(
            "DELETE FROM semantic_revision_producers WHERE revision_id LIKE '%:1'",
            [],
        )
        .unwrap();
        assert!(
            compare(&db, 2, "producer")
                .unwrap_err()
                .contains("producer missing")
        );
        // A basis with its context is not missing one.
        let db = fixture(0);
        db.execute(&basis(1), []).unwrap();
        db.execute("INSERT INTO semantic_projection_contexts VALUES(1)", [])
            .unwrap();
        assert_eq!(compare(&db, 2, "producer"), Ok(4));
    }

    /// The finished overview of two languages with a producer each: fresh, and when the revision
    /// reads its documents from an older one. The status, which reads file by file, has the same
    /// site counts and documents.
    #[cfg(feature = "test-support")]
    #[test]
    fn the_overview_counts_each_language_at_its_own_basis() {
        use crate::model::SemanticStatus;
        let js = "function f() { f(); f(); }\n";
        let files = [
            ("a.js", js),
            ("b.js", js),
            ("c.js", js),
            ("a.py", "def f():\n    f()\n"),
            ("b.py", "def f():\n    f()\n"),
        ]
        .map(|(path, text)| (path.to_owned(), text.to_owned()));
        let (_state, workspace, store, older) = mcp_read::find_scope_tests::indexed(&files);
        std::fs::write(workspace.path().join("c.js"), "function g() {}\n").unwrap();
        let (pin, _) = crate::index_coordinator::reconcile_workspace(
            &store,
            &crate::model::IndexOptions::new(workspace.path().to_owned()),
            &std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            |_| {},
        )
        .unwrap();
        assert_ne!(pin, older);
        let [older, key] = [older, pin].map(semantic_pin_key);
        let change = |sql: &[&str]| {
            let db = store.cache_write().unwrap();
            db.pragma_update(None, "foreign_keys", "OFF").unwrap();
            for sql in sql {
                let sql = sql.replace("HEAD", &key).replace("OLD", &older);
                assert!(db.execute(&sql, []).unwrap() >= 1, "{sql}");
            }
            db.pragma_update(None, "foreign_keys", "ON").unwrap();
        };
        // By language: producer, tier counts, freshness, bound, unresolved and skipped sites,
        // and the documents of an older basis.
        let overview = || {
            let response = store.evidence_response().unwrap();
            let tiers = response.mcp_language_tiers().unwrap();
            let status = response.status().unwrap();
            [("javascript", "js"), ("python", "py")].map(|(language, producer)| {
                let at = MCP_LANGUAGES
                    .iter()
                    .position(|name| *name == language)
                    .unwrap();
                let tier = &tiers[at];
                let row = status
                    .semantic_languages
                    .iter()
                    .find(|row| row.language == language)
                    .unwrap();
                assert_eq!(tier.producer_id.as_deref(), Some(producer));
                assert_eq!(tier.sites, row.sites, "{language}");
                assert_eq!(
                    format!("{:?}", tier.documents),
                    format!("{:?}", row.documents)
                );
                (
                    tier.counts,
                    tier.freshness,
                    [
                        tier.sites.bound,
                        tier.sites.unresolved,
                        tier.sites.opaque_skips.macro_invocation,
                    ],
                    tier.documents
                        .iter()
                        .map(|d| (d.path.clone(), d.projection.semantic_status))
                        .collect::<Vec<_>>(),
                )
            })
        };
        change(&[
            "INSERT INTO semantic_producers VALUES('js','1',hex(zeroblob(32)),'semantic','utf8','executable'),('py','1',hex(zeroblob(32)),'semantic','utf8','executable')",
            "INSERT INTO semantic_producer_languages VALUES('js','1','javascript',0),('py','1','python',0)",
            "INSERT INTO semantic_revision_producers(revision_id,id,version,context_mode) VALUES('HEAD','js','1','fullCaptured'),('HEAD','py','1','fullCaptured')",
            "INSERT INTO semantic_payloads(payload_id,producer_id,producer_version,language,path,version_id,bound_calls,unresolved_calls) VALUES
             (1,'js','1','javascript','a.js','v',2,0),(2,'js','1','javascript','b.js','v',1,1),
             (3,'py','1','python','a.py','v',1,0),(4,'py','1','python','b.py','v',0,1)",
            "INSERT INTO semantic_coverage VALUES
             (1,'HEAD','js','1','javascript','a.js',1,1,'complete',NULL,1),
             (2,'HEAD','js','1','javascript','b.js',1,1,'partial','x',2),
             (3,'HEAD','js','1','javascript','c.js',1,0,'omitted','x',NULL),
             (4,'HEAD','py','1','python','a.py',1,1,'complete',NULL,3),
             (5,'HEAD','py','1','python','b.py',1,1,'complete',NULL,4)",
            "INSERT INTO semantic_coverage_reasons(payload_id,tuple_id,macro_invocation,attribute_item,macro_definition,other,capped,omitted,captured_diagnostics) VALUES(2,NULL,3,0,0,0,0,0,0)",
        ]);
        assert_eq!(
            overview(),
            [
                ([2, 1, 1, 0, 1], "fresh", [3, 1, 3], vec![]),
                ([2, 2, 0, 0, 0], "fresh", [1, 1, 0], vec![]),
            ]
        );
        // JavaScript's evidence stays at an older revision and `a.js` needs it again. Python's is
        // current, so it has no older basis.
        change(&[
            "INSERT INTO semantic_revision_producers(revision_id,id,version,context_mode) VALUES('OLD','js','1','fullCaptured'),('OLD','py','1','fullCaptured')",
            "UPDATE semantic_coverage SET revision_id='OLD' WHERE producer_id='js'",
            "INSERT INTO semantic_projection_origins VALUES('HEAD','js','OLD')",
            "INSERT INTO semantic_projection_documents VALUES
             ('HEAD','js','javascript','a.js',1),('HEAD','js','javascript','b.js',0),('HEAD','js','javascript','c.js',0)",
        ]);
        let [older, again] = [SemanticStatus::OlderBasis, SemanticStatus::NeedsReimport];
        let documents = |found: &[(&str, SemanticStatus)]| {
            found
                .iter()
                .map(|(path, status)| ((*path).to_owned(), *status))
                .collect::<Vec<_>>()
        };
        let javascript = (
            [1, 0, 1, 0, 1],
            "possiblyStale",
            [1, 1, 3],
            documents(&[("a.js", again), ("b.js", older), ("c.js", older)]),
        );
        assert_eq!(
            overview(),
            [
                javascript.clone(),
                ([2, 2, 0, 0, 0], "fresh", [1, 1, 0], vec![]),
            ]
        );
        // Now Python's stays there too, and `b.py` needs it again.
        change(&[
            "UPDATE semantic_coverage SET revision_id='OLD' WHERE producer_id='py'",
            "INSERT INTO semantic_projection_origins VALUES('HEAD','py','OLD')",
            "INSERT INTO semantic_projection_documents VALUES('HEAD','py','python','a.py',0),('HEAD','py','python','b.py',1)",
        ]);
        assert_eq!(
            overview(),
            [
                javascript,
                (
                    [1, 1, 0, 0, 0],
                    "possiblyStale",
                    [1, 0, 0],
                    documents(&[("a.py", older), ("b.py", again)]),
                ),
            ]
        );
    }

    #[cfg(feature = "test-support")]
    #[test]
    fn a_revisions_projections_take_no_statement_for_each_document() {
        let measure = |more: i64| {
            let db = fixture(more);
            let (found, ran) = mcp_read::find_scope_tests::statements(&db, || {
                document_projections(&db, pin(2), &selection("producer")).unwrap()
            });
            assert_eq!(found.len() as i64, 4 + more);
            ran
        };
        assert_eq!(measure(0), measure(40));
    }
}
