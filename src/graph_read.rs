//! Rooted call-graph reads over the one admitted selected SQLite snapshot.
//!
//! The pure engine in `graph_query` asks a [`SnapshotGraphSource`] for facts; every fact it
//! reads is recorded so a byte-reduced answer can be re-evaluated without SQL (#40).
mod sequence_callbacks;
use crate::model::*;
use crate::store::unmeasured::{Probe, Unmeasured, callee_gaps};
use crate::store::{
    AutoRunLabels, EvidenceResponse, ReadRevision, SelectedDocument, SelectedIntegrity, Store,
    V8NativeScope, id_codec, native_first, read_native_calls_v8, read_native_coverage_v8,
    read_native_declarations_v8, read_native_macro_expansions, read_semantic_history,
    read_semantic_tuple_for_call, semantic_display, semantic_payload, semantic_pin_key,
    v8_native_scope_for, v8_owner_scope_for,
};
use crate::{
    graph_query::{
        DefaultProducers, DocumentFacts, GraphAnswer, GraphDirection, GraphFacts, GraphIntegrity,
        GraphQuery, GraphRequest, GraphSnapshot, GraphSource, HistoryFacts, SemanticDocument,
        evaluate,
    },
    native_records::DocumentKey,
    semantic_records as sem,
};
use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OptionalExtension, params};
pub(super) use sequence_callbacks::syntax_callbacks;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

/// The kinds of semantic tuple read a graph makes, counted in tests (#1701).
#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum SemanticRead {
    /// Every fact of a document's tuple.
    Whole,
    /// One call's bindings and their proofs.
    Call,
    /// One declaration's fact proofs.
    Declaration,
    /// The coverage alone.
    Coverage,
}

#[cfg(test)]
thread_local! {
    static SEMANTIC_READS: std::cell::RefCell<BTreeMap<SemanticRead, usize>> =
        const { std::cell::RefCell::new(BTreeMap::new()) };
}

#[cfg(test)]
fn count_semantic_read(kind: SemanticRead) {
    SEMANTIC_READS.with(|reads| *reads.borrow_mut().entry(kind).or_default() += 1);
}

/// The semantic tuple reads this thread made since the last call, by kind.
#[cfg(test)]
pub(crate) fn take_semantic_reads() -> BTreeMap<SemanticRead, usize> {
    SEMANTIC_READS.with(|reads| std::mem::take(&mut *reads.borrow_mut()))
}

/// How many distinct proof ordinals the selected tuple's declaration facts naming `syntax_id`
/// refer to: its declaration bindings, the symbols that declare it and the type relationships
/// whose source it is, selected as the keyed proof read selects them.
fn declaration_proof_ordinals(
    db: &Connection,
    tuple: i64,
    key: &DocumentKey,
    syntax_id: &str,
) -> Result<usize> {
    let id = id_codec::encode_sid(syntax_id).ok_or_else(|| {
        SelectedIntegrity("store_unavailable: invalid graph declaration identity".into())
    })?;
    let count: i64 = db
        .prepare_cached(
            "SELECT count(*) FROM (
               SELECT provenance_ordinal FROM semantic_declaration_bindings
                 WHERE payload_id=?1 AND syntax_id=?2
               UNION SELECT s.provenance_ordinal FROM semantic_symbols s
                 JOIN semantic_symbol_targets t ON t.symbol_id=s.symbol_id
                 WHERE s.payload_id=?1 AND t.kind='internal' AND t.internal_syntax_id=?2
                   AND t.internal_language=?3 AND t.internal_path=?4
               UNION SELECT provenance_ordinal FROM semantic_type_relationships
                 WHERE payload_id=?1 AND source_kind='internal' AND source_internal_syntax_id=?2
                   AND source_internal_language=?3 AND source_internal_path=?4)",
        )?
        .query_row(
            params![
                db.query_row(
                    "SELECT payload_id FROM semantic_coverage WHERE tuple_id=?1",
                    [tuple],
                    |row| row.get::<_, Option<i64>>(0),
                )?,
                id,
                key.language,
                key.path
            ],
            |row| row.get(0),
        )?;
    Ok(usize::try_from(count)?)
}

fn integrity_error(message: &str) -> anyhow::Error {
    SelectedIntegrity(format!("store_unavailable: {message}")).into()
}

/// Corruption found by the engine fails like any other selected-read corruption (#261).
fn engine_error(error: anyhow::Error) -> anyhow::Error {
    match error.downcast::<GraphIntegrity>() {
        Ok(integrity) => SelectedIntegrity(integrity.0).into(),
        Err(error) => error,
    }
}

fn native_to_semantic<T: serde::Serialize, U: serde::de::DeserializeOwned>(value: &T) -> Result<U> {
    serde_json::to_value(value)
        .and_then(serde_json::from_value)
        .map_err(|error| SelectedIntegrity(format!("store_unavailable: {error}")).into())
}

struct SnapshotGraphSource<'a> {
    db: &'a Connection,
    selected: &'a ReadRevision,
    /// An explicit producer; `None` selects each language's default producer (#483).
    producer: Option<String>,
    snapshot: GraphSnapshot,
    scopes: BTreeMap<DocumentKey, V8NativeScope>,
    declaration_roles: BTreeMap<(DocumentKey, String), crate::native_records::DeclarationRole>,
    facts: GraphFacts,
    check: &'a mut dyn FnMut() -> Result<()>,
    /// The read's automatic re-run labels, applied to the default's language notes (#1255).
    labels: &'a AutoRunLabels,
    /// #1701: caller mode reads documents lean. A document's semantic evidence is its
    /// coverage, the evidence of its proven caller sites ([`GraphSource::site_document`])
    /// and, by key, its returned nodes' declaration-fact proofs, never all its facts.
    lean: bool,
}

impl SnapshotGraphSource<'_> {
    fn scope(&mut self, key: &DocumentKey) -> Result<V8NativeScope> {
        if let Some(scope) = self.scopes.get(key) {
            return Ok(scope.clone());
        }
        let scope = v8_native_scope_for(self.db, key, self.selected)?.ok_or_else(|| {
            SelectedIntegrity("store_unavailable: call graph document missing".into())
        })?;
        self.scopes.insert(key.clone(), scope.clone());
        Ok(scope)
    }

    /// The per-language default selection, read once and recorded in the facts (#483).
    fn defaults(&mut self) -> Result<&DefaultProducers> {
        if self.facts.defaults.is_none() {
            let mut defaults = semantic_display::default_producers(self.db, &self.selected.key)?;
            self.labels.relabel(&mut defaults);
            self.facts.defaults = Some(defaults);
        }
        Ok(self.facts.defaults.as_ref().expect("defaults read"))
    }

    /// The producer of a document in `language`: the explicit one when it covers the
    /// language, else the language's default.
    fn producer_for(&mut self, language: &str) -> Result<Option<String>> {
        match &self.producer {
            Some(producer) => Ok(self
                .facts
                .producers
                .get(producer)
                .is_some_and(|languages| languages.contains(language))
                .then(|| producer.clone())),
            None => Ok(self.defaults()?.producer(language).map(str::to_owned)),
        }
    }

    fn read_document(&mut self, key: &DocumentKey) -> Result<DocumentFacts> {
        let scope = self.scope(key)?;
        let declarations = read_native_declarations_v8(self.db, &scope, None, true)?
            .into_iter()
            .map(|declaration| (declaration.syntax_id.clone(), declaration))
            .collect();
        let mut calls: BTreeMap<String, Vec<crate::native_records::Call>> = BTreeMap::new();
        for call in read_native_calls_v8(self.db, &scope, None)? {
            calls
                .entry(call.owner_syntax_id.clone())
                .or_default()
                .push(call);
        }
        let native_coverage = native_to_semantic(&read_native_coverage_v8(self.db, &scope)?)?;
        let hash: String = self.db.query_row(
            "SELECT content_hash FROM document_versions d JOIN native_source_sets s ON s.id=?2 WHERE d.id=?1 AND d.language=?3 AND d.path=?4",
            params![scope.version_id, scope.key.source_set_id, scope.key.language, scope.key.path],
            |r| r.get(0),
        )?;
        let native_provenance = native_to_semantic(&crate::native_records::Provenance {
            id: scope.proof_id(),
            producer_id: scope.producer_id.clone(),
            document: scope.key.clone(),
            revision_id: scope.native_revision_id.clone(),
            content_hash: hash,
            evidence_kind: "measuredSyntax".into(),
            basis: None,
            freshness: "fresh".into(),
            derived_from: None,
        })?;
        let producer = self.producer_for(&key.language)?;
        let projection = producer
            .as_deref()
            .map(|producer| {
                native_first::semantic_projection_for(
                    self.db,
                    self.selected.pin,
                    producer,
                    &key.language,
                    &key.path,
                )
            })
            .transpose()?
            .flatten();
        let semantic = match producer {
            // The coverage alone: no call's evidence (#1701).
            Some(producer) if self.lean => self.read_semantic_for(&producer, key, Some(&[]))?,
            Some(producer) => self.read_semantic(&producer, key)?,
            None => None,
        };
        Ok(DocumentFacts {
            projection,
            key: key.clone(),
            declarations,
            calls,
            macro_expansions: read_native_macro_expansions(self.db, &scope)?,
            native_coverage,
            native_provenance,
            semantic,
        })
    }

    /// One call's site evidence, as [`Self::read_document`] reads its document's projection and
    /// semantic evidence, with only that call's bindings and their proofs (#1617).
    fn call_semantic(
        &mut self,
        key: &DocumentKey,
        call_id: &str,
    ) -> Result<(
        Option<crate::model::SemanticProjection>,
        Option<SemanticDocument>,
    )> {
        let Some(producer) = self.producer_for(&key.language)? else {
            return Ok((None, None));
        };
        let call = id_codec::encode_occ(call_id)
            .context(SelectedIntegrity("invalid selected call ID".into()))?;
        let semantic = self.read_semantic_for(&producer, key, Some(&call))?;
        let projection = match &semantic {
            Some(semantic) => semantic.projection.clone(),
            None => native_first::semantic_projection_for(
                self.db,
                self.selected.pin,
                &producer,
                &key.language,
                &key.path,
            )?,
        };
        Ok((projection, semantic))
    }

    /// `None` when the producer has no coverage row for the document; the engine reports it.
    fn read_semantic(&self, producer: &str, key: &DocumentKey) -> Result<Option<SemanticDocument>> {
        self.read_semantic_for(producer, key, None)
    }

    /// [`Self::read_semantic`], restricted to one call's bindings and their proofs when `call`
    /// names one. An empty `call` names none: the coverage alone.
    fn read_semantic_for(
        &self,
        producer: &str,
        key: &DocumentKey,
        call: Option<&[u8]>,
    ) -> Result<Option<SemanticDocument>> {
        self.read_semantic_restricted(producer, key, call, None)
    }

    /// The selected tuple's semantic evidence, restricted to one call (`call`) or to the
    /// proofs of the declaration facts naming one declaration (`declaration`, no facts).
    fn read_semantic_restricted(
        &self,
        producer: &str,
        key: &DocumentKey,
        call: Option<&[u8]>,
        declaration: Option<&str>,
    ) -> Result<Option<SemanticDocument>> {
        #[cfg(test)]
        count_semantic_read(match (call, declaration) {
            (_, Some(_)) => SemanticRead::Declaration,
            (Some([]), None) => SemanticRead::Coverage,
            (Some(_), None) => SemanticRead::Call,
            (None, None) => SemanticRead::Whole,
        });
        let projection = native_first::semantic_projection_for(
            self.db,
            self.selected.pin,
            producer,
            &key.language,
            &key.path,
        )?;
        if projection
            .as_ref()
            .is_some_and(|projection| projection.semantic_status.is_pending())
        {
            return Ok(None);
        }
        let basis_key = projection.as_ref().map_or_else(
            || self.selected.key.clone(),
            |projection| semantic_pin_key(projection.semantic_basis_pin),
        );
        let tuple: Option<i64> = self.db.query_row(
            "SELECT tuple_id FROM semantic_coverage WHERE revision_id=?1 AND producer_id=?2 AND language=?3 AND path=?4",
            params![basis_key, producer, key.language, key.path], |r| r.get(0),
        ).optional()?;
        let tuple = tuple.context(SelectedIntegrity("missing producer coverage tuple".into()))?;
        let snapshot = read_semantic_tuple_for_call(
            self.db,
            &basis_key,
            Some(tuple),
            declaration,
            true,
            call,
        )?;
        let [coverage] = <[_; 1]>::try_from(snapshot.coverage).map_err(|_| {
            SelectedIntegrity("incompatible_index: corrupt selected semantic coverage".into())
        })?;
        if let Some(declaration) = declaration {
            // The keyed read selects proof rows by the ordinals the declaration's facts name,
            // so a missing row would just be absent. Every named proof must be there, as the
            // whole-tuple decoder requires of each fact it decodes (#1701 review).
            let named = declaration_proof_ordinals(self.db, tuple, key, declaration)?;
            ensure!(
                named == snapshot.provenance.len(),
                SelectedIntegrity("incompatible_index: semantic fact without provenance".into())
            );
        }
        Ok(Some(SemanticDocument {
            projection,
            coverage,
            provenance: snapshot
                .provenance
                .into_iter()
                .map(|proof| (proof.id.clone(), proof))
                .collect(),
            call_bindings: snapshot.call_bindings,
            declaration_bindings: snapshot.declaration_bindings,
            symbols: snapshot.symbols,
            type_relationships: snapshot.type_relationships,
        }))
    }
}

impl GraphSource for SnapshotGraphSource<'_> {
    fn visit_incoming(
        &mut self,
        target: &crate::native_records::Declaration,
        admit: &mut crate::call_selection::IncomingFilter<'_>,
        visit: &mut crate::call_selection::IncomingVisitor<'_>,
    ) -> Result<()> {
        let Some(lookup) = &target.lookup_key else {
            return Ok(());
        };
        let key = &target.document;
        let directory = key.path.rsplit_once('/').map_or("", |(dir, _)| dir);
        let mut ranked = self
            .db
            .prepare_cached(crate::store::mcp_read::RANKED_INCOMING_CALLS)?;
        let mut rows = ranked.query(params![
            self.selected.key,
            key.source_set_id,
            key.language,
            lookup,
            key.path,
            directory,
            -1,
            Option::<String>::None,
        ])?;
        loop {
            self.check_work()?;
            let Some(row) = rows.next()? else {
                return Ok(());
            };
            let caller_key = DocumentKey {
                source_set_id: key.source_set_id.clone(),
                language: key.language.clone(),
                path: row.get(3)?,
            };
            let role =
                crate::native_records::DeclarationRole::from_stored(&row.get::<_, String>(4)?)
                    .map_err(|error| SelectedIntegrity(error.to_string()))?;
            if !admit(&caller_key.path, role) {
                continue;
            }
            let scope = self.scope(&caller_key)?;
            let version: String = row.get(0)?;
            ensure!(
                version == scope.version_id,
                SelectedIntegrity("incoming graph call proof mismatch".into())
            );
            let call_id = id_codec::decode_occ(&row.get::<_, Vec<u8>>(1)?)?;
            let caller_id = id_codec::decode_sid(&row.get::<_, Vec<u8>>(2)?)?;
            let ordinal = usize::try_from(row.get::<_, i64>(5)?)
                .map_err(|error| SelectedIntegrity(error.to_string()))?;
            // #1617: only this call's evidence; the engine reads the whole document of a
            // proven caller alone.
            let (projection, semantic) = self.call_semantic(&caller_key, &call_id)?;
            let site = crate::call_selection::IncomingSite {
                document: caller_key,
                caller_id,
                role,
                call_id,
                ordinal,
                projection,
                semantic,
            };
            visit(self, &site)?;
        }
    }

    fn snapshot(&self) -> &GraphSnapshot {
        &self.snapshot
    }

    fn producer_languages(&mut self, producer_id: &str) -> Result<Option<BTreeSet<String>>> {
        if let Some(languages) = self.facts.producers.get(producer_id) {
            return Ok(Some(languages.clone()));
        }
        let languages = self
            .db
            .prepare(
                "SELECT l.language FROM semantic_revision_producers p JOIN semantic_producer_languages l ON l.id=p.id AND l.version=p.version WHERE p.revision_id=?1 AND p.id=?2",
            )?
            .query_map(params![self.selected.key, producer_id], |r| {
                r.get::<_, String>(0)
            })?
            .collect::<rusqlite::Result<BTreeSet<_>>>()?;
        if languages.is_empty() {
            return Ok(None);
        }
        self.facts
            .producers
            .insert(producer_id.to_string(), languages.clone());
        Ok(Some(languages))
    }

    fn default_producers(&mut self) -> Result<Option<DefaultProducers>> {
        Ok(Some(self.defaults()?.clone()))
    }

    fn locate(&mut self, syntax_id: &str) -> Result<Option<DocumentKey>> {
        if let Some(location) = self.facts.locations.get(syntax_id) {
            return Ok(location.clone());
        }
        let key = v8_owner_scope_for(self.db, syntax_id, self.selected)?.map(|scope| {
            let key = scope.key.clone();
            self.scopes.insert(key.clone(), scope);
            key
        });
        self.facts
            .locations
            .insert(syntax_id.to_string(), key.clone());
        Ok(key)
    }

    fn source_bytes(&mut self, key: &DocumentKey) -> Result<Option<Vec<u8>>> {
        let scope = self.scope(key)?;
        crate::store::mcp_read::native_source_bytes(self.db, &scope).map(Some)
    }

    fn projection_endpoint(
        &mut self,
        projection: &crate::model::SemanticProjection,
        producer: &str,
        document: &DocumentKey,
    ) -> Result<Option<crate::model::BoundaryReason>> {
        let eligible = native_first::endpoint_boundary(
            self.db,
            self.selected.pin,
            producer,
            &document.language,
            &document.path,
            projection.semantic_basis_pin,
        )?;
        self.facts.projection_endpoints.insert(
            (
                producer.to_owned(),
                document.clone(),
                serde_json::to_string(&projection.semantic_basis_pin)?,
            ),
            eligible,
        );
        Ok(eligible)
    }

    fn declaration_role(
        &mut self,
        key: &DocumentKey,
        syntax_id: &str,
    ) -> Result<crate::native_records::DeclarationRole> {
        let cache_key = (key.clone(), syntax_id.to_string());
        if let Some(role) = self.declaration_roles.get(&cache_key) {
            return Ok(*role);
        }
        let scope = self.scope(key)?;
        let id = id_codec::encode_sid(syntax_id).ok_or_else(|| {
            SelectedIntegrity("store_unavailable: invalid graph declaration identity".into())
        })?;
        let stored: String = self
            .db
            .query_row(
                "SELECT role FROM native_version_declarations WHERE vid=?1 AND syntax_id=?2",
                params![scope.vid, id],
                |row| row.get(0),
            )
            .optional()?
            .ok_or_else(|| {
                SelectedIntegrity("store_unavailable: graph declaration role missing".into())
            })?;
        let role = crate::native_records::DeclarationRole::from_stored(&stored)
            .map_err(|error| SelectedIntegrity(error.to_string()))?;
        self.declaration_roles.insert(cache_key, role);
        Ok(role)
    }

    fn document(&mut self, key: &DocumentKey) -> Result<Arc<DocumentFacts>> {
        if let Some(document) = self.facts.documents.get(key) {
            return Ok(document.clone());
        }
        let document = Arc::new(self.read_document(key)?);
        self.facts.documents.insert(key.clone(), document.clone());
        Ok(document)
    }

    fn site_document(
        &mut self,
        site: &crate::call_selection::IncomingSite,
    ) -> Result<Arc<DocumentFacts>> {
        let document = self.document(&site.document)?;
        let (Some(evidence), Some(semantic)) = (&site.semantic, &document.semantic) else {
            return Ok(document);
        };
        if !self.lean
            || semantic
                .call_bindings
                .iter()
                .any(|binding| binding.call_id.as_deref() == Some(site.call_id.as_str()))
        {
            return Ok(document);
        }
        // Merge this call's bindings and their proofs, read once for the site, into the
        // recorded document, so the facts replay without SQL.
        drop(document);
        let mut document = self
            .facts
            .documents
            .remove(&site.document)
            .expect("document recorded above");
        let merged = Arc::make_mut(&mut document)
            .semantic
            .as_mut()
            .expect("semantic evidence checked above");
        ensure!(
            merged.coverage == evidence.coverage,
            SelectedIntegrity("caller site evidence from another tuple".into())
        );
        merged
            .call_bindings
            .extend(evidence.call_bindings.iter().cloned());
        for (id, proof) in &evidence.provenance {
            merged.provenance.insert(id.clone(), proof.clone());
        }
        self.facts
            .documents
            .insert(site.document.clone(), document.clone());
        Ok(document)
    }

    fn declaration_proofs(
        &mut self,
        key: &DocumentKey,
        syntax_id: &str,
    ) -> Result<Option<Vec<sem::Provenance>>> {
        if !self.lean {
            return Ok(None);
        }
        let cache_key = (key.clone(), syntax_id.to_owned());
        let recorded = self.facts.declaration_proofs.get_or_insert_default();
        if let Some(proofs) = recorded.get(&cache_key) {
            return Ok(Some(proofs.clone()));
        }
        let producer = self
            .producer_for(&key.language)?
            .ok_or_else(|| integrity_error("lean declaration proofs without a producer"))?;
        let semantic = self
            .read_semantic_restricted(&producer, key, None, Some(syntax_id))?
            .ok_or_else(|| integrity_error("lean declaration proofs without evidence"))?;
        let proofs: Vec<_> = semantic.provenance.into_values().collect();
        self.facts
            .declaration_proofs
            .get_or_insert_default()
            .insert(cache_key, proofs.clone());
        Ok(Some(proofs))
    }

    fn history(&mut self, key: &DocumentKey, syntax_id: &str) -> Result<Option<Arc<HistoryFacts>>> {
        let cache_key = (key.clone(), syntax_id.to_string());
        if let Some(history) = self.facts.history.get(&cache_key) {
            return Ok(history.clone());
        }
        let producer = self
            .producer_for(&key.language)?
            .ok_or_else(|| anyhow::anyhow!("call graph history requires a producer"))?;
        let history = read_semantic_history(
            self.db,
            &self.selected.key,
            self.selected.pin.index_revision,
            &producer,
            key,
            syntax_id,
        )?
        .map(|history| {
            let freshness = history.presentation_freshness;
            Arc::new(HistoryFacts {
                coverage: history.coverage,
                provenance: history
                    .provenance
                    .into_iter()
                    .map(|proof| sem::Provenance { freshness, ..proof })
                    .collect(),
            })
        });
        self.facts.history.insert(cache_key, history.clone());
        Ok(history)
    }

    fn names_declaration(&mut self, call: &crate::native_records::Call) -> Result<bool> {
        if let Some(named) = self.facts.named_calls.get(&call.id) {
            return Ok(*named);
        }
        let scope = self.scope(&call.document)?;
        let owner = id_codec::encode_sid(&call.owner_syntax_id).ok_or_else(|| {
            SelectedIntegrity("store_unavailable: invalid graph call owner identity".into())
        })?;
        // The call's stored callee key, then a declaration with that key in a document of
        // the call's language in the admitted revision: the incoming-calls name relation.
        let named: bool = self
            .db
            .prepare_cached(
                "SELECT EXISTS(SELECT 1 FROM native_version_calls c CROSS JOIN native_version_declarations n CROSS JOIN revision_documents m WHERE c.vid=?2 AND c.owner_syntax_id=?3 AND c.ordinal=?4 AND n.lookup_key=c.callee_lookup_key AND m.vid=n.vid AND m.revision_id=?1 AND m.language=c.language)",
            )?
            .query_row(
                params![
                    self.selected.key,
                    scope.vid,
                    owner,
                    i64::try_from(call.ordinal)?
                ],
                |row| row.get(0),
            )?;
        self.facts.named_calls.insert(call.id.clone(), named);
        Ok(named)
    }

    fn check(&mut self) -> Result<()> {
        #[cfg(feature = "test-support")]
        crate::testing::phase_hook("call_graph_node")?;
        (self.check)()
    }

    fn check_work(&mut self) -> Result<()> {
        (self.check)()
    }
}

/// Bound the exact facts the shared decoder will read, without loading unrelated tuple facts.
fn navigation_call_budget(
    db: &Connection,
    projection: &semantic_payload::PayloadProjection<'_>,
    revision_key: &str,
    tuple: i64,
    call: &[u8],
    reader: &mut crate::navigation::Reader<'_>,
) -> Result<bool> {
    let native = projection.native();
    let payload = projection.payload_id;
    let sql = "SELECT length(CAST(json_object('tuple_id',tuple_id,'revision_id',revision_id,'producer_id',producer_id,'producer_version',producer_version,'language',language,'path',path,'requested',requested,'selected',selected,'state',state,'diagnostic',diagnostic) AS BLOB)) FROM semantic_coverage WHERE tuple_id=?1
UNION ALL
SELECT length(CAST(json_object('tuple_id',?1,'kind',kind,'ordinal',ordinal,'role',role) AS BLOB)) FROM semantic_coverage_roles WHERE payload_id=?6 OR tuple_id=?1
UNION ALL
SELECT length(CAST(json_object('id',id,'version',version,'executable_hash',executable_hash,'kind',kind,'position_encoding',position_encoding) AS BLOB)) FROM semantic_producers WHERE (id,version) IN (SELECT producer_id,producer_version FROM semantic_coverage WHERE tuple_id=?1)
UNION ALL
SELECT length(CAST(json_object('id',id,'version',version,'language',language,'ordinal',ordinal) AS BLOB)) FROM semantic_producer_languages WHERE (id,version) IN (SELECT producer_id,producer_version FROM semantic_coverage WHERE tuple_id=?1)
UNION ALL
SELECT length(CAST(json_object('binding_id',binding_id,'tuple_id',?1,'ordinal',ordinal,'call_id',hex(call_id),'join_document_language',join_document_language,'join_document_path',join_document_path,'join_native_revision_id',COALESCE(join_native_revision_id,?4),'join_content_hash',lower(hex(join_content_hash)),'join_start',join_start,'join_end',join_end,'join_kind',join_kind,'join_status',join_status,'join_diagnostic',join_diagnostic,'resolution',resolution,'declared_kind',declared_kind,'declared_internal_syntax_id',hex(declared_internal_syntax_id),'declared_internal_language',declared_internal_language,'declared_internal_path',declared_internal_path,'declared_internal_native_revision_id',CASE WHEN declared_kind='internal' THEN COALESCE(declared_internal_native_revision_id,?4) END,'declared_external_scheme',declared_external_scheme,'declared_external_symbol',declared_external_symbol,'declared_external_scope',declared_external_scope,'declared_external_language',declared_external_language,'declared_external_path',declared_external_path,'dispatch',{DISPATCH},'possible_dispatch_complete',possible_dispatch_complete,'stale_target',stale_target,'provenance_id',(SELECT COALESCE(p.provenance_id,printf('%064d',0)) FROM semantic_provenance p WHERE p.payload_id=b.payload_id AND p.ordinal=b.provenance_ordinal)) AS BLOB)) FROM semantic_call_bindings b WHERE payload_id=?6 AND call_id=?2
UNION ALL
SELECT length(CAST(json_object('binding_id',binding_id,'ordinal',ordinal,'kind',kind,'internal_syntax_id',hex(internal_syntax_id),'internal_language',internal_language,'internal_path',internal_path,'internal_native_revision_id',CASE WHEN kind='internal' THEN COALESCE(internal_native_revision_id,?4) END,'external_scheme',external_scheme,'external_symbol',external_symbol,'external_scope',external_scope,'external_language',external_language,'external_path',external_path) AS BLOB)) FROM semantic_call_candidates WHERE binding_id IN (SELECT binding_id FROM semantic_call_bindings WHERE payload_id=?6 AND call_id=?2)
UNION ALL
SELECT length(CAST(json_object('binding_id',binding_id,'ordinal',ordinal,'kind',kind,'internal_syntax_id',hex(internal_syntax_id),'internal_language',internal_language,'internal_path',internal_path,'internal_native_revision_id',CASE WHEN kind='internal' THEN COALESCE(internal_native_revision_id,?4) END,'external_scheme',external_scheme,'external_symbol',external_symbol,'external_scope',external_scope,'external_language',external_language,'external_path',external_path) AS BLOB)) FROM semantic_call_possible_dispatch WHERE binding_id IN (SELECT binding_id FROM semantic_call_bindings WHERE payload_id=?6 AND call_id=?2)
UNION ALL
SELECT length(CAST(json_object('binding_id',binding_id,'ordinal',ordinal,'candidate_id',hex(candidate_id)) AS BLOB)) FROM semantic_call_join_candidates WHERE binding_id IN (SELECT binding_id FROM semantic_call_bindings WHERE payload_id=?6 AND call_id=?2)
UNION ALL
SELECT length(CAST(json_object('tuple_id',?1,'provenance_id',COALESCE(p.provenance_id,printf('%064d',0)),'content_hash',lower(hex(pay.content_hash)),'evidence_kind',p.evidence_kind,'freshness',(SELECT f.freshness FROM semantic_coverage_freshness f WHERE f.revision_id=?5 AND f.tuple_id=?1 AND f.basis_id=p.basis_id),'basis_id',p.basis_id,'capture_id',p.capture_id,'derived_from_provenance_id',CASE WHEN p.derived_from_provenance_id IS NULL THEN NULL ELSE lower(hex(p.derived_from_provenance_id)) END,'derived_from_record_kind',r.record_kind,'derived_from_fact_digest',CASE WHEN r.fact_digest IS NULL THEN NULL ELSE lower(hex(r.fact_digest)) END) AS BLOB)) FROM semantic_provenance p LEFT JOIN semantic_payloads pay ON pay.payload_id=p.payload_id LEFT JOIN semantic_raw_proofs r ON r.capture_id=p.capture_id AND r.proof_id=p.derived_from_provenance_id WHERE p.payload_id=?6 AND p.ordinal IN (SELECT provenance_ordinal FROM semantic_call_bindings WHERE payload_id=?6 AND call_id=?2)
UNION ALL
SELECT length(CAST(json_object('basis_id',basis_id,'tuple_id',?1,'producer_id',producer_id,'producer_version',producer_version,'producer_hash',producer_hash,'artifact_hash',artifact_hash,'language',language,'source_set_id',source_set_id,'captured_native_revision_id',captured_native_revision_id,'source_manifest_hash',source_manifest_hash,'toolchain_hash',toolchain_hash,'config_hash',config_hash,'dependency_hash',dependency_hash) AS BLOB)) FROM semantic_basis WHERE basis_id IN (SELECT basis_id FROM semantic_provenance WHERE payload_id=?6 AND ordinal IN (SELECT provenance_ordinal FROM semantic_call_bindings WHERE payload_id=?6 AND call_id=?2))
UNION ALL
SELECT length(CAST(json_object('basis_id',basis_id,'ordinal',ordinal,'lookup_key',lookup_key) AS BLOB)) FROM semantic_basis_lookup_dependencies WHERE basis_id IN (SELECT basis_id FROM semantic_provenance WHERE payload_id=?6 AND ordinal IN (SELECT provenance_ordinal FROM semantic_call_bindings WHERE payload_id=?6 AND call_id=?2))
UNION ALL
SELECT length(CAST(json_object('capture_id',p.capture_id,'proof_id',lower(hex(p.proof_id)),'record_kind',p.record_kind,'fact_digest',lower(hex(p.fact_digest)),'language',d.language,'path',d.path) AS BLOB)) FROM semantic_raw_proofs p JOIN semantic_raw_proof_documents d ON d.document_id=p.document_id WHERE (p.capture_id,p.proof_id) IN (SELECT capture_id,derived_from_provenance_id FROM semantic_provenance WHERE payload_id=?6 AND ordinal IN (SELECT provenance_ordinal FROM semantic_call_bindings WHERE payload_id=?6 AND call_id=?2))
UNION ALL
SELECT length(CAST(json_object('capture_id',capture_id,'producer_id',producer_id,'artifact_hash',artifact_hash,'source_set_id',source_set_id,'captured_revision',captured_revision,'decoder_version',decoder_version) AS BLOB)) FROM semantic_raw_captures WHERE capture_id IN (SELECT capture_id FROM semantic_provenance WHERE payload_id=?6 AND ordinal IN (SELECT provenance_ordinal FROM semantic_call_bindings WHERE payload_id=?6 AND call_id=?2))
LIMIT ?3";
    // #1279: the call's rows are sized with the dispatch the shared projection reads at ?5.
    let sql = sql.replacen(
        "{DISPATCH}",
        &semantic_payload::projected_dispatch_sql("b", "?5"),
        1,
    );
    let mut statement = db.prepare(&sql)?;
    let mut rows = statement.query(params![
        tuple,
        call,
        (crate::navigation::QUERY_ROWS + 1) as i64,
        native,
        revision_key,
        payload
    ])?;
    let mut count = 0;
    while let Some(row) = rows.next()? {
        count += 1;
        if count > crate::navigation::QUERY_ROWS || !reader.charge(row.get::<_, i64>(0)? as usize) {
            reader.clipped();
            return Ok(false);
        }
    }
    Ok(true)
}

pub(super) fn navigation_calls(
    store: &Store,
    db: &Connection,
    selected: &ReadRevision,
    document: Option<&SelectedDocument>,
    selector: &crate::navigation::SourceSelector,
    reader: &mut crate::navigation::Reader<'_>,
) -> Result<()> {
    use crate::native_records::{Call, Range};
    let Some(producer) = selector.semantic_producer_id.as_deref() else {
        return Ok(());
    };
    let Some(document) = document else {
        return Ok(());
    };
    let (source_set_id, revision_id): (String, String) = db.query_row(
        "SELECT source_set_id,native_revision_id FROM native_revisions WHERE id=?1",
        [&selected.key],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    let snapshot = GraphSnapshot {
        source_set_id: source_set_id.clone(),
        revision_id: revision_id.clone(),
    };
    let mut check = || Ok(());
    let mut source = SnapshotGraphSource {
        db,
        selected,
        producer: Some(producer.to_string()),
        snapshot: snapshot.clone(),
        scopes: BTreeMap::new(),
        declaration_roles: BTreeMap::new(),
        facts: GraphFacts::memo(snapshot),
        check: &mut check,
        labels: &AutoRunLabels::default(),
        lean: false,
    };
    let Some(languages) = source.producer_languages(producer)? else {
        return Err(crate::navigation::InvalidRequest(
            "Semantic producer is not published for the selected revision.",
        )
        .into());
    };
    if !languages.contains(&document.file.language) {
        return Ok(());
    }
    let key = DocumentKey {
        source_set_id,
        language: document.file.language.clone(),
        path: selector.path.clone(),
    };
    let projection = native_first::semantic_projection_for(
        db,
        selected.pin,
        producer,
        &key.language,
        &key.path,
    )?;
    if projection
        .as_ref()
        .is_some_and(|projection| projection.semantic_status.is_pending())
    {
        return Ok(());
    }
    let basis_key = projection.as_ref().map_or_else(
        || selected.key.clone(),
        |projection| semantic_pin_key(projection.semantic_basis_pin),
    );
    let tuple: Option<i64> = db.query_row(
        "SELECT tuple_id FROM semantic_coverage WHERE revision_id=?1 AND producer_id=?2 AND language=?3 AND path=?4",
        params![basis_key, producer, key.language, key.path], |row| row.get(0),
    ).optional()?;
    let tuple = tuple.context(SelectedIntegrity("missing producer coverage tuple".into()))?;
    // The calls share one copy of the document's identity (#1431).
    let identity = crate::native_records::RowIdentity::new(
        key.clone(),
        &revision_id,
        &source.scope(&key)?.proof_id(),
    );
    let mut target_documents = BTreeMap::new();
    let local = document.graph_calls.iter().filter(|call| {
        call.path == selector.path
            && call.range.start_line <= selector.line
            && (call.range.end_line > selector.line
                || call.range.end_line == selector.line && call.range.end_column > 1)
    });
    for (index, measured) in local.enumerate() {
        if index >= crate::navigation::QUERY_ROWS
            || !reader.charge(serde_json::to_vec(measured)?.len())
        {
            reader.clipped();
            break;
        }
        let call = Call {
            id: measured.id.clone(),
            owner_syntax_id: measured.caller.clone(),
            ordinal: measured.ordinal,
            document: identity.document.clone(),
            revision_id: identity.revision_id.clone(),
            range: Range {
                start: measured.range.start_byte,
                end: measured.range.end_byte,
            },
            callee_range: measured.callee_range.as_ref().map(|range| Range {
                start: range.start_byte,
                end: range.end_byte,
            }),
            spelling: measured.callee_text.clone(),
            region_ids: measured.regions.clone(),
            provenance_id: identity.provenance_id.clone(),
        };
        let encoded = id_codec::encode_occ(&call.id).context(SelectedIntegrity(
            "invalid selected navigation call ID".into(),
        ))?;
        let payload_projection = semantic_payload::project_payload(
            db,
            &basis_key,
            tuple,
            semantic_payload::FreshnessSource::Stored,
        )?;
        if !navigation_call_budget(db, &payload_projection, &basis_key, tuple, &encoded, reader)? {
            break;
        }
        let facts =
            read_semantic_tuple_for_call(db, &basis_key, Some(tuple), None, true, Some(&encoded))?;
        let [coverage] = <[_; 1]>::try_from(facts.coverage)
            .map_err(|_| SelectedIntegrity("corrupt selected semantic coverage".into()))?;
        let semantic = SemanticDocument {
            projection: projection.clone(),
            coverage,
            provenance: facts
                .provenance
                .into_iter()
                .map(|proof| (proof.id.clone(), proof))
                .collect(),
            call_bindings: facts.call_bindings,
            declaration_bindings: vec![],
            symbols: vec![],
            type_relationships: vec![],
        };
        let disposition = crate::graph_query::call_disposition(Some(&semantic), &call, &mut source)
            .map_err(engine_error)?;
        if disposition.boundary_reason != crate::model::BoundaryReason::None {
            continue;
        }
        let Some((id, target_key)) = disposition.exact_target else {
            continue;
        };
        if source.locate(id)?.as_ref() != Some(target_key) {
            continue;
        }
        if !target_documents.contains_key(target_key) {
            let target = if target_key == &key {
                document.nodes.clone()
            } else {
                store
                    .selected_graph_document_for(db, &target_key.path, selected)?
                    .nodes
            };
            target_documents.insert(target_key.clone(), target);
        }
        if let Some(symbol) = target_documents[target_key]
            .iter()
            .find(|symbol| symbol.id == *id && symbol.path == target_key.path)
        {
            for symbol in reader.symbol_records([symbol.clone()])? {
                reader.add_call(symbol, &call)?;
            }
        }
    }
    Ok(())
}

/// #1687: the engine's view of a store probe of unmeasured source: how many documents could
/// hold a site, and the first place.
impl From<&crate::store::unmeasured::Unmeasured> for crate::graph_query::SiteGaps {
    fn from(unmeasured: &crate::store::unmeasured::Unmeasured) -> Self {
        Self {
            documents: unmeasured.documents,
            first: unmeasured
                .samples
                .first()
                .map(|place| (place.path.clone(), place.line)),
        }
    }
}

/// Enrich the existing syntax tree at its already selected transaction/revision.
///
/// With fresh bindings from the sole producer covering the seed's language (#483), each
/// measured call carries the engine's disposition. Exact direct/constructor targets become
/// participants, and the first call to each one has the target's own measured body expanded
/// beneath it, within the view's step, depth and participant bounds (#522). Calls bound to
/// external declarations (the standard library included) are incidental: counted, and
/// hidden unless `show_all`. Without fresh evidence for the seed the syntax view is kept,
/// and `semantic.reason` says why; its seed is still probed for unmeasured source (#1687).
pub(super) fn sequence_calls(
    store: &Store,
    db: &Connection,
    selected: &ReadRevision,
    view: &mut crate::behavior::SequenceView,
    show_all: bool,
    interactions: bool,
    labels: &AutoRunLabels,
) -> Result<()> {
    use crate::behavior::{EvidenceTier, SequenceLimit, SequenceSemantic, cap_visible};
    use crate::graph_query::{self as engine, GraphNode};
    let (source_set_id, revision_id): (String, String) = db.query_row(
        "SELECT source_set_id,native_revision_id FROM native_revisions WHERE id=?1",
        [&selected.key],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    let snapshot = GraphSnapshot {
        source_set_id: source_set_id.clone(),
        revision_id: revision_id.clone(),
    };
    let mut check = || Ok(());
    // Each document uses its language's default producer (#483).
    let mut source = SnapshotGraphSource {
        db,
        selected,
        producer: None,
        snapshot: snapshot.clone(),
        scopes: BTreeMap::new(),
        declaration_roles: BTreeMap::new(),
        facts: GraphFacts::memo(snapshot),
        check: &mut check,
        labels,
        lean: false,
    };
    let key = source
        .locate(&view.seed.id)?
        .ok_or_else(|| SelectedIntegrity("selected sequence declaration missing".into()))?;
    let defaults = source.defaults()?.clone();
    let Some(producer) = defaults.producer(&key.language).map(str::to_owned) else {
        if defaults
            .by_language
            .get(&key.language)
            .is_some_and(|producers| producers.len() > 1)
        {
            view.warnings
                .push(engine::multiple_producers_note(&key.language));
        }
        view.semantic = SequenceSemantic::syntax(defaults.note(&key.language));
        cap_visible(view, crate::behavior::MAX_STEPS);
        let document = source.document(&key)?;
        let seed = document
            .declarations
            .get(&view.seed.id)
            .ok_or_else(|| SelectedIntegrity("selected sequence declaration missing".into()))?;
        return seed_gaps(store, db, selected, view, seed);
    };
    let languages = defaults.languages();
    let document = source.document(&key)?;
    if let Some(projection) = &document.projection {
        view.semantic
            .documents
            .push(crate::model::DocumentSemanticStatus {
                producer_id: producer.clone(),
                language: key.language.clone(),
                path: key.path.clone(),
                projection: projection.clone(),
            });
        view.warnings.push(
            "Native result with historical semantic basis; no current semantic absence is implied."
                .into(),
        );
    }
    let declaration = document
        .declarations
        .get(&view.seed.id)
        .ok_or_else(|| SelectedIntegrity("selected sequence declaration missing".into()))?
        .clone();
    let Some(semantic) = engine::semantic(Some(&languages), &document).map_err(engine_error)?
    else {
        if let Some(projection) = &document.projection {
            fn mark_pending(
                steps: &mut [crate::behavior::SequenceStep],
                projection: &crate::model::SemanticProjection,
            ) {
                for step in steps {
                    if step.call_id.is_some() {
                        step.call_evidence = Some(crate::behavior::CallEvidence {
                            projection: Some(projection.clone()),
                            historical_freshness: None,
                            boundary_reason: crate::model::BoundaryReason::pending(
                                projection.semantic_status,
                            ),
                            resolution: None,
                            dispatch: None,
                            freshness: None,
                            provenance_id: None,
                            external_package: None,
                            semantic_basis: None,
                            dispatch_target: None,
                        });
                    }
                    mark_pending(&mut step.children, projection);
                    mark_pending(&mut step.alternate, projection);
                    mark_pending(&mut step.folded, projection);
                }
            }
            mark_pending(&mut view.steps, projection);
        }
        cap_visible(view, crate::behavior::MAX_STEPS);
        return seed_gaps(store, db, selected, view, &declaration);
    };
    let seed_calls = document
        .calls
        .get(&view.seed.id)
        .map(Vec::as_slice)
        .unwrap_or_default();
    if let Some(reason) =
        syntax_fallback(semantic, seed_calls, &document, &view.seed.id, &mut source)?
    {
        let documents = std::mem::take(&mut view.semantic.documents);
        view.semantic = SequenceSemantic::syntax(Some(reason));
        view.semantic.documents = documents;
        cap_visible(view, crate::behavior::MAX_STEPS);
        return seed_gaps(store, db, selected, view, &declaration);
    }
    view.semantic = SequenceSemantic {
        documents: view.semantic.documents.clone(),
        tier: EvidenceTier::Semantic,
        producer_id: Some(producer.clone()),
        reason: None,
    };
    // Syntax receiver groups are display hints, not resolved participant lanes.
    view.participants
        .retain(|participant| participant.id == view.seed.id);
    let mut columns = Columns::default();
    let (_, column) = columns.of(store, db, selected, &view.seed.id, &view.seed.path)?;
    if let Some(participant) = view.participants.iter_mut().find(|p| p.id == view.seed.id) {
        participant.declaration = Some(view.seed.clone());
        participant.column = Some(column);
    }
    // Hidden incidental calls do not count toward the visible bound (#536): hide them
    // first, then bound what is shown. The work bound already holds every step built. A
    // seed with a resolved target keeps room for the callee bodies it expands (#542).
    let mut targets = BTreeSet::new();
    let mut bodies = BTreeMap::new();
    let mut accessors = BTreeMap::new();
    hide_incidental(
        &mut source,
        &languages,
        show_all,
        &mut view.steps,
        &document,
        &view.seed.id,
        &mut targets,
        &mut |id, key| expandable(store, db, selected, &mut bodies, id, key),
        &mut |id, key| accessor(store, db, selected, &mut accessors, id, key),
    )?;
    // Interactions (#663) draw only calls between columns, so the visible step bound, which
    // counts internal steps, is not theirs: the browser bounds the arrows after filtering.
    // A view with no shown call is drawn calls-first and keeps the visible bound.
    let interactions = interactions && shows_call(&view.steps);
    if !interactions {
        // The reserve applies only when a call that may expand is among the steps it keeps.
        let reserve = shown_within(&view.steps, &targets, &mut { crate::behavior::SEED_STEPS });
        cap_visible(
            view,
            if reserve {
                crate::behavior::SEED_STEPS
            } else {
                crate::behavior::MAX_STEPS
            },
        );
    }
    let mut enrichment = Enrichment {
        store,
        db,
        selected,
        source: &mut source,
        languages: &languages,
        revision: view.revision,
        show_all,
        interactions,
        participants: &mut view.participants,
        warnings: &mut view.warnings,
        searched: vec![declaration.clone()],
        nodes: vec![GraphNode {
            declaration,
            depth: 0,
        }],
        edges: vec![],
        expanded: BTreeSet::new(),
        stack: vec![view.seed.id.clone()],
        used: crate::behavior::visible_count(&view.steps),
        work: crate::behavior::step_count(&view.steps),
        truncated: false,
        limits: BTreeSet::new(),
        accessors,
        bodies,
        columns,
    };
    let seed_id = view.seed.id.clone();
    enrichment.steps(&mut view.steps, &document, &seed_id, 0)?;
    // #888: callbacks that hold an interaction, after the view's own steps and bounds.
    enrichment.callbacks(
        &mut sequence_callbacks::CallbackReader::default(),
        &mut view.steps,
        &seed_id,
        None,
        &seed_id,
        0,
    )?;
    let Enrichment {
        nodes,
        edges,
        truncated,
        limits,
        searched,
        ..
    } = enrichment;
    crate::behavior_columns::disambiguate(&mut view.participants);
    view.hidden_steps = crate::behavior::hidden_count(&view.steps);
    view.incidental_steps = crate::behavior::incidental_count(&view.steps);
    view.truncated |= truncated;
    for limit in limits {
        view.limit(limit);
    }
    if view.truncated_by.contains(&SequenceLimit::Participants) {
        view.warnings
            .push("Sequence participant limit reached; additional targets are not shown.".into());
    }
    let request = GraphRequest {
        source_set_id,
        revision_id,
        root_syntax_id: view.seed.id.clone(),
        semantic_producer_id: Some(producer),
        depth: 1,
        max_nodes: 20,
        max_calls: 200,
        include_external: true,
        include_tests: true,
        direction: GraphDirection::Callees,
        app_paths: None,
    };
    for document in source.facts.documents.values() {
        if let Some(projection) = &document.projection {
            let producer_id = defaults
                .producer(&document.key.language)
                .unwrap_or("")
                .to_owned();
            let status = crate::model::DocumentSemanticStatus {
                producer_id,
                language: document.key.language.clone(),
                path: document.key.path.clone(),
                projection: projection.clone(),
            };
            if !view.semantic.documents.contains(&status) {
                view.semantic.documents.push(status);
            }
        }
    }
    // #1687: `coverageIncomplete` only when unmeasured source in a searched body could hold
    // a call, as a callee graph scopes it to its expanded nodes.
    let facts = crate::store::unmeasured::facts::Facts::new(store.probe_memo.clone());
    let unmeasured =
        crate::store::unmeasured::callee_gaps(db, &facts, selected, &searched, &mut || Ok(()))?;
    let gaps = engine::SiteGaps::from(&unmeasured);
    view.semantic_warnings = engine::occurrence_warnings(
        &request,
        &mut source,
        Some(&languages),
        &nodes,
        &edges,
        &gaps,
    )
    .map_err(engine_error)?;
    view.warnings.extend(
        view.semantic_warnings
            .iter()
            .map(|warning| warning.message.clone()),
    );
    Ok(())
}

/// #1687: a Sequence view that keeps syntax searched only its seed, so its `coverageIncomplete`
/// is the seed's own: unmeasured source inside the seed that could hold a call. The fallback
/// keeps its reason; this adds the warning an enriched view of the same seed would give.
fn seed_gaps(
    store: &Store,
    db: &Connection,
    selected: &ReadRevision,
    view: &mut crate::behavior::SequenceView,
    seed: &crate::native_records::Declaration,
) -> Result<()> {
    use crate::graph_query as engine;
    let facts = crate::store::unmeasured::facts::Facts::new(store.probe_memo.clone());
    let unmeasured =
        crate::store::unmeasured::callee_gaps(db, &facts, selected, [seed], &mut || Ok(()))?;
    if let Some(warning) = engine::SiteGaps::from(&unmeasured).warning(engine::SEQUENCE_GAP) {
        view.warnings.push(warning.message.clone());
        view.semantic_warnings.insert(0, warning);
    }
    Ok(())
}

/// Whether one of `calls` has a fresh selected binding; `stale` is set when one has a stale one.
fn calls_are_fresh<'a>(
    semantic: &SemanticDocument,
    calls: impl IntoIterator<Item = &'a crate::native_records::Call>,
    source: &mut dyn GraphSource,
    stale: &mut bool,
) -> Result<bool> {
    for call in calls {
        match crate::graph_query::call_disposition(Some(semantic), call, source)
            .map_err(engine_error)?
            .selected
        {
            Some((_, proof))
                if proof.freshness == sem::Freshness::Fresh
                    || semantic.projection.is_some()
                        && proof.freshness != sem::Freshness::Stale =>
            {
                return Ok(true);
            }
            Some(_) => *stale = true,
            None => {}
        }
    }
    Ok(false)
}

/// Why a seed with a selected producer still shows syntax (#522): its coverage is not
/// usable, or none of its measured calls, or of its closures' (#1881), has a fresh selected
/// binding. One fresh binding is enough to enrich; the others then keep their own stale or
/// missing boundaries.
fn syntax_fallback(
    semantic: &SemanticDocument,
    calls: &[crate::native_records::Call],
    document: &DocumentFacts,
    seed: &str,
    source: &mut SnapshotGraphSource<'_>,
) -> Result<Option<String>> {
    use sem::CoverageState;
    let path = &semantic.coverage.document_path;
    let coverage = &semantic.coverage;
    if !coverage.selected {
        return Ok(Some(format!(
            "Semantic coverage of {path} is not selected at this index revision; showing syntax."
        )));
    }
    if !matches!(
        coverage.state,
        CoverageState::Complete | CoverageState::Partial
    ) {
        let state = serde_json::to_value(coverage.state)?;
        return Ok(Some(format!(
            "Semantic coverage of {path} is {}; showing syntax.",
            state.as_str().unwrap_or("unusable")
        )));
    }
    if calls.is_empty() {
        return Ok(None);
    }
    let mut stale = false;
    if calls_are_fresh(semantic, calls, source, &mut stale)? {
        return Ok(None);
    }
    let closures = crate::closures::Closures::new(document.declarations.values(), &mut || {
        Ok(source.source_bytes(&document.key)?.map(Into::into))
    })?;
    let closures = closures.within(seed);
    let inner = closures.iter().filter_map(|id| document.calls.get(*id));
    if calls_are_fresh(semantic, inner.flatten(), source, &mut stale)? {
        return Ok(None);
    }
    Ok(Some(if stale {
        format!(
            "Semantic evidence for {path} is stale: it was imported for an earlier version of the file. Showing syntax."
        )
    } else {
        "No semantic binding covers this method's calls; showing syntax.".to_string()
    }))
}

/// One enrichment pass over a view's steps and the callee bodies it expands.
struct Enrichment<'a, 'b> {
    store: &'a Store,
    db: &'a Connection,
    selected: &'a ReadRevision,
    source: &'b mut SnapshotGraphSource<'a>,
    languages: &'b BTreeSet<String>,
    revision: IndexPin,
    show_all: bool,
    /// Interactions candidates (#663): expansion is not bounded by visible steps.
    interactions: bool,
    participants: &'b mut Vec<crate::behavior::Participant>,
    warnings: &'b mut Vec<String>,
    nodes: Vec<crate::graph_query::GraphNode>,
    edges: Vec<crate::graph_query::GraphEdge>,
    /// Targets whose body has been expanded once, or was refused by a bound.
    expanded: BTreeSet<String>,
    /// #1687: the seed and every body the view searched for calls, whose unmeasured source
    /// could hold a call the view does not show.
    searched: Vec<crate::native_records::Declaration>,
    /// The owners on the current expansion path; a target on it is not re-entered.
    stack: Vec<String>,
    /// Shown steps in the view so far, expanded bodies included: the visible bound (#536).
    used: usize,
    /// Every step built so far, hidden ones included: the work bound (#536).
    work: usize,
    /// Truncated by an adapter bound with no typed limit.
    truncated: bool,
    limits: BTreeSet<crate::behavior::SequenceLimit>,
    /// The trivial accessors (#543) of each target document read so far, by path.
    accessors: BTreeMap<String, BTreeSet<String>>,
    /// The functions and methods of each target document read so far, by path (#542).
    bodies: BTreeMap<String, BTreeSet<String>>,
    columns: Columns,
}

/// What the column of a declaration is read from (#558), memoized per view: each document
/// once, and the number of Rust types of each name once.
#[derive(Default)]
struct Columns {
    documents: BTreeMap<String, crate::behavior_columns::DocumentColumns>,
    rust_types: BTreeMap<String, usize>,
}

impl Columns {
    /// The declaration `id` in the document at `path`, and its column.
    fn of(
        &mut self,
        store: &Store,
        db: &Connection,
        selected: &ReadRevision,
        id: &str,
        path: &str,
    ) -> Result<(Symbol, crate::behavior::SequenceColumn)> {
        use std::collections::btree_map::Entry;
        let document = match self.documents.entry(path.to_owned()) {
            Entry::Occupied(known) => known.into_mut(),
            Entry::Vacant(slot) => {
                let document = store.selected_graph_document_for(db, path, selected)?;
                slot.insert(crate::behavior_columns::DocumentColumns {
                    language: document.file.language,
                    nodes: document
                        .nodes
                        .into_iter()
                        .map(|node| (node.id.clone(), node))
                        .collect(),
                    text: document.file.text,
                })
            }
        };
        let symbol = document
            .nodes
            .get(id)
            .cloned()
            .ok_or_else(|| SelectedIntegrity("selected sequence target missing".into()))?;
        let rust_types = &mut self.rust_types;
        let column = document.owner(&symbol).column(&mut |name| {
            if let Some(known) = rust_types.get(name) {
                return Ok(*known);
            }
            let count = db.query_row(
                "SELECT count(DISTINCT d.syntax_id) FROM native_version_declarations d
                 JOIN revision_documents m ON m.vid=d.vid
                 WHERE d.name=?1 AND d.kind='type' AND m.language='rust' AND m.revision_id=?2",
                params![name, selected.key],
                |row| row.get::<_, i64>(0),
            )?;
            let count = count as usize;
            rust_types.insert(name.to_owned(), count);
            Ok(count)
        })?;
        Ok((symbol, column))
    }
}

/// Whether the declaration `id` in `key` is a trivial accessor (#543), from its own body in
/// the selected snapshot; memoized in `memo`.
fn accessor(
    store: &Store,
    db: &Connection,
    selected: &ReadRevision,
    memo: &mut BTreeMap<String, BTreeSet<String>>,
    id: &str,
    key: &DocumentKey,
) -> Result<bool> {
    if !memo.contains_key(&key.path) {
        // One read and one parse per target document.
        let document = store.selected_graph_document_for(db, &key.path, selected)?;
        let accessors =
            crate::behavior_incidental::trivial_accessors(&document.file, &document.nodes);
        memo.insert(key.path.clone(), accessors);
    }
    Ok(memo[&key.path].contains(id))
}

/// Sets which of `steps`, measured in `owner`'s body in `document`, are shown, before the
/// visible bound is applied (#536). A standalone call bound to an external declaration is
/// incidental and hidden unless `show_all`; a call with a fresh exact internal target is
/// never hidden by a spelling heuristic (JavaScript `console.log`), nor is its body; a
/// chain whose calls are all hidden is hidden. A call that may return early (#542) is
/// control flow, so it is never incidental. Adds to `targets` the step IDs of calls with a
/// resolved target other than `owner` itself, the calls that may expand a body (#542).
///
/// #543: a logging call stays hidden even when it resolves to a local wrapper (an owner
/// exception to the rule above), and a call whose fresh exact target is a trivial accessor
/// (`accessor`) is incidental too. Each incidental step carries its reason.
#[allow(clippy::too_many_arguments)]
fn hide_incidental(
    source: &mut SnapshotGraphSource<'_>,
    languages: &BTreeSet<String>,
    show_all: bool,
    steps: &mut [crate::behavior::SequenceStep],
    document: &DocumentFacts,
    owner: &str,
    targets: &mut BTreeSet<String>,
    expandable: &mut dyn FnMut(&str, &DocumentKey) -> Result<bool>,
    accessor: &mut dyn FnMut(&str, &DocumentKey) -> Result<bool>,
) -> Result<()> {
    use crate::behavior::IncidentalReason;
    use crate::{graph_query as engine, model::BoundaryReason};
    let semantic = engine::semantic(Some(languages), document).map_err(engine_error)?;
    for at in 0..steps.len() {
        let step = &mut steps[at];
        source.check_work()?;
        hide_incidental(
            source,
            languages,
            show_all,
            &mut step.children,
            document,
            owner,
            targets,
            expandable,
            accessor,
        )?;
        hide_incidental(
            source,
            languages,
            show_all,
            &mut step.alternate,
            document,
            owner,
            targets,
            expandable,
            accessor,
        )?;
        if step.kind == "group"
            && !step.children.is_empty()
            && step.children.iter().all(|child| child.hidden)
        {
            step.hidden = true;
        }
        let Some(call) = step
            .call_id
            .as_deref()
            .and_then(|id| document.calls.get(owner)?.iter().find(|call| call.id == id))
        else {
            continue;
        };
        let disposition = engine::call_disposition(semantic, call, source).map_err(engine_error)?;
        let reason = disposition.boundary_reason;
        if step.incidental == Some(IncidentalReason::Logging) {
            // Hidden (unless `show_all`) by the logging rule, resolved or not.
        } else if reason == BoundaryReason::None {
            let (id, key) = disposition.exact_target.expect("eligible target is exact");
            if step.folded.is_empty() && accessor(id, key)? {
                // Its receiver and argument steps go with it, except calls that may expand.
                let keep = |s: &crate::behavior::SequenceStep| targets.contains(&s.id);
                crate::behavior_incidental::mark_with_operands(
                    steps,
                    at,
                    IncidentalReason::Accessor,
                    show_all,
                    &keep,
                );
            } else {
                step.hidden = false;
                // Only a call `expand` could build reserves room: not recursion into the
                // owner, nor a target that is not a function or method (a class constructor).
                if id != owner && expandable(id, key)? {
                    targets.insert(step.id.clone());
                }
            }
        } else if is_incidental(step, reason) {
            step.incidental = Some(IncidentalReason::External);
            step.hidden |= !show_all;
        }
    }
    Ok(())
}

/// Whether `id` in `key` is a function or method, the targets `expand` can build (#542);
/// `memo` holds each target document's such declarations, by path.
fn expandable(
    store: &Store,
    db: &Connection,
    selected: &ReadRevision,
    memo: &mut BTreeMap<String, BTreeSet<String>>,
    id: &str,
    key: &DocumentKey,
) -> Result<bool> {
    if !memo.contains_key(&key.path) {
        let document = store.selected_graph_document_for(db, &key.path, selected)?;
        let callables = document
            .nodes
            .into_iter()
            .filter(|node| matches!(node.kind, SymbolKind::Function | SymbolKind::Method))
            .map(|node| node.id)
            .collect();
        memo.insert(key.path.clone(), callables);
    }
    Ok(memo[&key.path].contains(id))
}

/// Whether `steps` show a call: what the browser's Interactions view draws from (#663).
fn shows_call(steps: &[crate::behavior::SequenceStep]) -> bool {
    steps.iter().filter(|step| !step.hidden).any(|step| {
        step.kind == "call"
            || step.call_id.is_some()
            || shows_call(&step.children)
            || shows_call(&step.alternate)
    })
}

/// Whether a step in `ids` is among the first `limit` shown steps of `steps`, in pre-order.
fn shown_within(
    steps: &[crate::behavior::SequenceStep],
    ids: &BTreeSet<String>,
    room: &mut usize,
) -> bool {
    for step in steps.iter().filter(|step| !step.hidden) {
        if *room == 0 {
            return false;
        }
        *room -= 1;
        if ids.contains(&step.id)
            || shown_within(&step.children, ids, room)
            || shown_within(&step.alternate, ids, room)
        {
            return true;
        }
    }
    false
}

/// Only a standalone call is incidental: one that already nests steps (an expanded body or
/// a chain) keeps them visible. A measured call the syntax adapter drew as a boundary (its
/// source-hint lanes were full) is still a call here: those hint lanes are not drawn.
fn is_incidental(
    step: &crate::behavior::SequenceStep,
    reason: crate::model::BoundaryReason,
) -> bool {
    reason == crate::model::BoundaryReason::External
        && matches!(step.kind.as_str(), "call" | "boundary")
        && step.children.is_empty()
        && step.alternate.is_empty()
        && step.folded.is_empty()
}

impl Enrichment<'_, '_> {
    fn warn(&mut self, message: String) {
        if !self.warnings.contains(&message) {
            self.warnings.push(message);
        }
    }

    /// Enriches `steps`, measured in `owner`'s body in `document`, at tree `depth`.
    fn steps(
        &mut self,
        steps: &mut [crate::behavior::SequenceStep],
        document: &DocumentFacts,
        owner: &str,
        depth: usize,
    ) -> Result<()> {
        use crate::{
            graph_query::{self as engine, GraphEdge, Visit},
            model::BoundaryReason,
        };
        let semantic = engine::semantic(Some(self.languages), document).map_err(engine_error)?;
        for step in steps {
            self.source.check_work()?;
            self.steps(&mut step.children, document, owner, depth + 1)?;
            self.steps(&mut step.alternate, document, owner, depth + 1)?;
            self.steps(&mut step.folded, document, owner, depth + 1)?;
            let Some(call) = step
                .call_id
                .as_deref()
                .and_then(|id| document.calls.get(owner)?.iter().find(|call| call.id == id))
            else {
                continue;
            };
            let disposition =
                engine::call_disposition(semantic, call, self.source).map_err(engine_error)?;
            let mut reason =
                if let Some(projection) = document.projection.as_ref().filter(|projection| {
                    semantic.is_none() && projection.semantic_status.is_pending()
                }) {
                    BoundaryReason::pending(projection.semantic_status)
                } else {
                    disposition.boundary_reason
                };
            // A hidden incidental step (an accessor, a logging call) takes no lane and has no
            // target (#547); its call evidence keeps the binding. Show all, which shows it,
            // gives it a lane.
            let laneless = step.hidden && step.incidental.is_some();
            if reason == BoundaryReason::None && !laneless {
                let (id, key) = disposition.exact_target.expect("eligible target is exact");
                if !self.participants.iter().any(|p| &p.id == id) {
                    let (target, column) =
                        self.columns
                            .of(self.store, self.db, self.selected, id, &key.path)?;
                    if crate::behavior_columns::fits(self.participants, &column) {
                        self.participant(target, column, key)?;
                    } else {
                        reason = BoundaryReason::NodeLimit;
                        self.limits
                            .insert(crate::behavior::SequenceLimit::Participants);
                    }
                }
                if reason == BoundaryReason::None {
                    step.target = Some(id.clone());
                }
            }
            let dispatch_target = disposition
                .exact_target
                .filter(|_| reason == BoundaryReason::Dispatch)
                .map(|(id, key)| {
                    let document = self.source.document(key)?;
                    let declaration = document.declarations.get(id).ok_or_else(|| {
                        SelectedIntegrity("selected sequence target missing".into())
                    })?;
                    Ok::<_, anyhow::Error>(crate::behavior::DispatchTarget {
                        id: id.clone(),
                        name: declaration.name.clone(),
                        kind: declaration.kind.clone(),
                        path: key.path.clone(),
                    })
                })
                .transpose()?;
            let selected = disposition.selected;
            let projection = document.projection.clone();
            step.call_evidence = Some(crate::behavior::CallEvidence {
                projection: projection.clone(),
                historical_freshness: selected.map(|(_, proof)| proof.freshness),
                boundary_reason: reason,
                resolution: selected.map(|(binding, _)| binding.resolution),
                dispatch: selected.map(|(binding, _)| binding.dispatch),
                freshness: selected.map(|(_, proof)| {
                    projection.as_ref().map_or(proof.freshness, |projection| {
                        projection.effective_freshness(proof.freshness)
                    })
                }),
                provenance_id: selected.map(|(binding, _)| binding.provenance_id.clone()),
                external_package: selected
                    .filter(|_| reason == BoundaryReason::External)
                    .and_then(|(binding, _)| match &binding.declared_target {
                        Some(sem::Target::External { symbol }) => {
                            crate::behavior::ExternalPackage::from_scip(&symbol.symbol)
                        }
                        _ => None,
                    }),
                semantic_basis: selected.and_then(|(_, proof)| proof.basis.clone()),
                dispatch_target,
            });
            self.edges.push(GraphEdge {
                call_site_count: 1,
                macro_call_sites: 0,
                call: call.clone(),
                from: call.owner_syntax_id.clone(),
                to: step.target.clone(),
                binding: selected.map(|(binding, _)| binding.clone()),
                projection: projection.clone(),
                historical_freshness: selected.map(|(_, proof)| proof.freshness),
                effective_freshness: selected.map(|(_, proof)| {
                    projection.as_ref().map_or(proof.freshness, |projection| {
                        projection.effective_freshness(proof.freshness)
                    })
                }),
                visit: if step.target.is_some() {
                    Visit::New
                } else {
                    Visit::Boundary
                },
                boundary_reason: reason,
            });
            // An incidental call (a trivial accessor, a logging wrapper) is never expanded.
            if let Some(target) = step.target.clone().filter(|_| step.incidental.is_none()) {
                self.expand(step, &target, depth)?;
            }
        }
        Ok(())
    }

    /// Adds the exact `target` in `key` as a participant, drawn in `column`.
    fn participant(
        &mut self,
        target: Symbol,
        column: crate::behavior::SequenceColumn,
        key: &crate::native_records::DocumentKey,
    ) -> Result<()> {
        let declaration = self
            .source
            .document(key)?
            .declarations
            .get(&target.id)
            .cloned()
            .ok_or_else(|| SelectedIntegrity("selected sequence target missing".into()))?;
        self.nodes.push(crate::graph_query::GraphNode {
            declaration,
            // The expansion level of the call that first reached it.
            depth: self.stack.len() as u64,
        });
        self.participants.push(crate::behavior::Participant {
            id: target.id.clone(),
            label: target.name.clone(),
            kind: serde_json::to_value(target.kind)?
                .as_str()
                .ok_or_else(|| SelectedIntegrity("invalid sequence target kind".into()))?
                .into(),
            identification: if self.source.document(key)?.projection.is_some() {
                "Exact historical semantic target from the labelled basis; native structure is current.".into()
            } else {
                "Fresh exact semantic call target in the selected snapshot.".into()
            },
            declaration: Some(target),
            column: Some(column),
        });
        Ok(())
    }

    /// Expands the measured body of `target` beneath `step`, once per target, when it fits
    /// the visible step, work and depth bounds and is not already on the expansion path.
    /// The body's incidental calls are hidden first, so they use no visible room (#536).
    fn expand(
        &mut self,
        step: &mut crate::behavior::SequenceStep,
        target: &str,
        depth: usize,
    ) -> Result<()> {
        use crate::behavior::{
            MAX_STEP_DEPTH, MAX_STEPS, MAX_WORK_STEPS, SequenceLimit, step_count, tree_depth,
            visible_count,
        };
        if self.stack.iter().any(|owner| owner == target) || !self.expanded.insert(target.into()) {
            return Ok(());
        }
        let Some(symbol) = self
            .participants
            .iter()
            .find(|p| p.id == target)
            .and_then(|p| p.declaration.clone())
            .filter(|symbol| matches!(symbol.kind, SymbolKind::Function | SymbolKind::Method))
        else {
            return Ok(());
        };
        let document =
            self.store
                .selected_graph_document_for(self.db, &symbol.path, self.selected)?;
        let mut calls = document.graph_calls;
        calls.sort_by(|a, b| (a.range.start_byte, &a.id).cmp(&(b.range.start_byte, &b.id)));
        let mut body = crate::behavior::build_sequence_work(
            self.revision,
            &symbol,
            &document.file,
            &calls,
            self.show_all,
        )?;
        if body.steps.is_empty() {
            // #1687: searched, with no measured call to show.
            let key = self
                .source
                .locate(target)?
                .ok_or_else(|| SelectedIntegrity("selected sequence target missing".into()))?;
            let declaration = self
                .source
                .document(&key)?
                .declarations
                .get(target)
                .cloned();
            self.searched.push(declaration.ok_or_else(|| {
                SelectedIntegrity("selected sequence target declaration missing".into())
            })?);
            return Ok(());
        }
        let work = step_count(&body.steps);
        if self.work + work > MAX_WORK_STEPS {
            self.limits.insert(SequenceLimit::WorkSteps);
            self.warn(format!(
                "Sequence work limit reached; the body of {} is not expanded.",
                symbol.name
            ));
            return Ok(());
        }
        let key = self
            .source
            .locate(target)?
            .ok_or_else(|| SelectedIntegrity("selected sequence target missing".into()))?;
        let callee = self.source.document(&key)?;
        let (store, db, selected) = (self.store, self.db, self.selected);
        let accessors = &mut self.accessors;
        let bodies = &mut self.bodies;
        // The same structural test protects an accessor's expandable operands here as in the
        // seed (#547 review); the reserve is the seed's only, so these targets are dropped.
        hide_incidental(
            self.source,
            self.languages,
            self.show_all,
            &mut body.steps,
            &callee,
            target,
            &mut BTreeSet::new(),
            &mut |id, key| expandable(store, db, selected, bodies, id, key),
            &mut |id, key| accessor(store, db, selected, accessors, id, key),
        )?;
        let shown = visible_count(&body.steps);
        if !self.interactions && self.used + shown > MAX_STEPS {
            self.limits.insert(SequenceLimit::VisibleSteps);
            self.warn(format!(
                "Sequence step limit reached; the body of {} is not expanded.",
                symbol.name
            ));
            return Ok(());
        }
        if depth + 1 + tree_depth(&body.steps) >= MAX_STEP_DEPTH {
            self.limits.insert(SequenceLimit::Depth);
            self.warn(format!(
                "Sequence depth limit reached; the body of {} is not expanded.",
                symbol.name
            ));
            return Ok(());
        }
        self.used += shown;
        self.work += work;
        let declaration = callee.declarations.get(target).cloned();
        self.searched.push(declaration.ok_or_else(|| {
            SelectedIntegrity("selected sequence target declaration missing".into())
        })?);
        fn relabel(steps: &mut [crate::behavior::SequenceStep], prefix: &str, lane: &str) {
            for step in steps {
                step.id = format!("{prefix}>{}", step.id);
                step.lane = Some(lane.to_owned());
                relabel(&mut step.children, prefix, lane);
                relabel(&mut step.alternate, prefix, lane);
                relabel(&mut step.folded, prefix, lane);
            }
        }
        relabel(&mut body.steps, &step.id, target);
        for warning in std::mem::take(&mut body.warnings) {
            self.warn(warning);
        }
        self.truncated |= body.truncated;
        self.limits.extend(body.truncated_by);
        self.stack.push(target.to_owned());
        self.steps(&mut body.steps, &callee, target, depth + 1)?;
        self.stack.pop();
        step.children = body.steps;
        Ok(())
    }
}

impl EvidenceResponse {
    /// Answers one rooted call-graph query over the admitted head. `check` runs during
    /// node and local-call inspection and aborts the query, with no answer, when it fails.
    pub fn graph_query(
        &self,
        query: &GraphQuery,
        expected: Option<IndexPin>,
        check: &mut dyn FnMut() -> Result<()>,
    ) -> Result<GraphAnswer> {
        self.graph_query_directed(query, GraphDirection::Callees, expected, check)
    }

    /// The selected store's rooted call graph in `direction` (#1687): the engine's answer,
    /// scoped by the store's probe of the unmeasured source that could hold a site of a node
    /// it expanded. Its prefixes reuse that probe. `check` runs during the expansion and the
    /// probe.
    pub fn graph_query_directed(
        &self,
        query: &GraphQuery,
        direction: GraphDirection,
        expected: Option<IndexPin>,
        check: &mut dyn FnMut() -> Result<()>,
    ) -> Result<GraphAnswer> {
        let mut answer = self.graph_query_reading(
            query,
            direction,
            expected,
            &mut *check,
            direction == GraphDirection::Callers,
        )?;
        if let Ok(result) = &mut answer.outcome {
            let unmeasured = self.mcp_graph_unmeasured(result, answer.basis, check)?;
            answer.gaps = (&unmeasured).into();
            result.scope_to_sites(&answer.gaps);
        }
        Ok(answer)
    }

    /// #1674: the documents whose unmeasured source could hold a site of a node the graph
    /// expanded: the nodes whose relation it searched below the requested depth (#1701), never
    /// a node at the depth bound, whose sites would lie past it, or one a deadline left
    /// unsearched. Callee mode probes each node's own range for a call; caller mode probes the
    /// node's searched scope (its source set and language) for a call spelled with its name.
    /// Each document counts once, however many nodes it could hold a site of.
    pub fn mcp_graph_unmeasured(
        &self,
        result: &crate::graph_query::GraphResult,
        pin: IndexPin,
        check: &mut dyn FnMut() -> Result<()>,
    ) -> Result<Unmeasured> {
        let selected = self.selected(Some(pin))?;
        let searched: BTreeSet<&str> = result.expanded.iter().map(String::as_str).collect();
        let expanded = result
            .nodes
            .iter()
            .map(|node| &node.declaration)
            .filter(|declaration| searched.contains(declaration.syntax_id.as_str()));
        let mut unmeasured = Unmeasured::default();
        match result.request.direction {
            GraphDirection::Callees => {
                unmeasured = callee_gaps(&self.db, &self.facts, &selected, expanded, check)?;
            }
            GraphDirection::Callers => {
                let mut by_scope: BTreeMap<(String, String), Vec<Probe<'_>>> = BTreeMap::new();
                for declaration in expanded {
                    if let Some(name) = declaration.lookup_key.as_deref() {
                        by_scope
                            .entry((
                                declaration.document.source_set_id.clone(),
                                declaration.document.language.clone(),
                            ))
                            .or_default()
                            .push(Probe::Name(name));
                    }
                }
                // The graph admits callers only in the `app` filter's files (#851), so only
                // their unmeasured source could hide one.
                let app = result.request.app_paths.as_deref();
                let keep = |key: &DocumentKey| {
                    by_scope.contains_key(&(key.source_set_id.clone(), key.language.clone()))
                        && app.is_none_or(|files| files.contains(&key.path))
                };
                let rust = by_scope.keys().any(|(_, language)| language == "rust");
                self.mcp_scope_each(&selected, &keep, true, rust, check, &mut |key, document| {
                    // A blocker outside the probed scopes matches any probe.
                    let probes = by_scope
                        .get(&(key.source_set_id.clone(), key.language.clone()))
                        .map_or(&[Probe::Within(0, usize::MAX)][..], Vec::as_slice);
                    self.mcp_probe_any(document, probes, &mut unmeasured)
                })?;
            }
        }
        Ok(unmeasured)
    }

    /// The engine's answer before the #1687 probe, reading documents lean or whole (#1701):
    /// an internal intermediate whose `partial` and `warnings` are the engine's own labels.
    /// `trellis_call_graph` expands it under its budget, probes it once under the hard
    /// deadline, and scopes the answer and every byte-fitted prefix with that one probe.
    /// [`Self::graph_query_directed`] returns it scoped.
    pub(crate) fn graph_query_reading(
        &self,
        query: &GraphQuery,
        direction: GraphDirection,
        expected: Option<IndexPin>,
        check: &mut dyn FnMut() -> Result<()>,
        lean: bool,
    ) -> Result<GraphAnswer> {
        let selected = self.selected(None)?;
        ensure!(
            expected.is_none_or(|pin| pin == selected.pin),
            "revision conflict: expected basis differs from admitted head"
        );
        let (source_set_id, revision_id): (String, String) = self
            .db
            .query_row(
                "SELECT source_set_id,native_revision_id FROM native_revisions WHERE id=?1",
                [&selected.key],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?
            .ok_or_else(|| SelectedIntegrity("call graph native revision row missing".into()))?;
        let requested = GraphRequest {
            source_set_id: source_set_id.clone(),
            revision_id: revision_id.clone(),
            root_syntax_id: query.root_syntax_id.clone(),
            semantic_producer_id: query.semantic_producer_id.clone(),
            depth: query.depth,
            max_nodes: query.max_nodes,
            max_calls: query.max_calls,
            include_external: query.include_external,
            include_tests: query.include_tests,
            direction,
            app_paths: query.app_paths.clone(),
        };
        let snapshot = GraphSnapshot {
            source_set_id,
            revision_id,
        };
        let mut source = SnapshotGraphSource {
            db: &self.db,
            selected: &selected,
            producer: query.semantic_producer_id.clone(),
            snapshot: snapshot.clone(),
            scopes: BTreeMap::new(),
            declaration_roles: BTreeMap::new(),
            facts: GraphFacts::memo(snapshot),
            check,
            labels: self.auto_run_labels(),
            lean,
        };
        let outcome = evaluate(&requested, &mut source).map_err(engine_error)?;
        Ok(GraphAnswer {
            basis: selected.pin,
            requested,
            outcome,
            facts: source.facts,
            gaps: Default::default(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn declaration_role_reads_only_the_pinned_row_and_rejects_corruption() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(
            "CREATE TABLE native_version_declarations(vid INTEGER,syntax_id BLOB,role TEXT);",
        )
        .unwrap();
        let id = format!("sid:v1:{}", "1".repeat(32));
        let encoded = id_codec::encode_sid(&id).unwrap();
        db.execute(
            "INSERT INTO native_version_declarations VALUES(1,?1,'production'),(2,?1,'test')",
            [&encoded],
        )
        .unwrap();
        let key = DocumentKey {
            source_set_id: "source-set:v1:test".into(),
            language: "rust".into(),
            path: "target.rs".into(),
        };
        let selected = ReadRevision::for_tests(
            IndexPin {
                index_generation: uuid::Uuid::nil(),
                index_revision: 1,
            },
            "selected".into(),
        );
        let snapshot = GraphSnapshot {
            source_set_id: key.source_set_id.clone(),
            revision_id: "revision".into(),
        };
        let scope = V8NativeScope::for_tests(
            selected.key.clone(),
            "version".into(),
            2,
            key.clone(),
            snapshot.revision_id.clone(),
            "native".into(),
        );
        let mut check = || Ok(());
        let mut source = SnapshotGraphSource {
            db: &db,
            selected: &selected,
            producer: None,
            snapshot: snapshot.clone(),
            scopes: BTreeMap::from([(key.clone(), scope)]),
            declaration_roles: BTreeMap::new(),
            facts: GraphFacts::memo(snapshot),
            check: &mut check,
            labels: &AutoRunLabels::default(),
            lean: false,
        };
        assert_eq!(
            source.declaration_role(&key, &id).unwrap(),
            crate::native_records::DeclarationRole::Test
        );
        assert!(source.facts.documents.is_empty());
        source.declaration_roles.clear();
        db.execute(
            "UPDATE native_version_declarations SET role='invalid' WHERE vid=2",
            [],
        )
        .unwrap();
        let invalid = source.declaration_role(&key, &id).unwrap_err();
        assert!(invalid.downcast_ref::<SelectedIntegrity>().is_some());
        db.execute("DELETE FROM native_version_declarations WHERE vid=2", [])
            .unwrap();
        let missing = source.declaration_role(&key, &id).unwrap_err();
        assert!(missing.downcast_ref::<SelectedIntegrity>().is_some());
    }

    #[test]
    fn graph_integrity_maps_to_selected_integrity() {
        let mapped = engine_error(GraphIntegrity("corrupt".into()).into());
        let integrity = mapped.downcast::<SelectedIntegrity>().unwrap();
        assert_eq!(integrity.0, "corrupt");
        let other = engine_error(anyhow::anyhow!("busy"));
        assert!(other.downcast_ref::<SelectedIntegrity>().is_none());
        assert_eq!(other.to_string(), "busy");
    }
}
