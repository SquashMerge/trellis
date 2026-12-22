//! #1690 slice 7: what a call graph would hold if it also followed producer calls. It is
//! measurement only, behind `test-support`: no tool or view reads it.
//!
//! The production engine and the production source are both unchanged. This source answers
//! as [`SnapshotGraphSource`] does, and adds each admitted producer call of a document as a
//! resolved call of its owner, tagged by its ID and by its own proof, so it is never grouped
//! with a native call.
use super::*;
use crate::call_selection::{IncomingFilter, IncomingSite, IncomingVisitor};
use std::{
    sync::Weak,
    time::{Duration, Instant},
};

const TAG: &str = "producer:";

/// One graph's counts.
#[derive(Clone, Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Traversal {
    pub nodes: usize,
    pub edges: usize,
    /// The edges that are producer calls.
    pub producer_edges: usize,
    /// The expansion's soft budget ran out (#1701).
    pub interrupted: bool,
    /// The scoped answer's `partial`; `None` when the call deadline passed before it was known.
    pub partial: Option<bool>,
    pub truncated: bool,
    pub expansion_micros: u128,
}

struct ProducerCall {
    language: String,
    path: String,
    range: crate::native_records::Range,
    owner: String,
    target: DocumentKey,
    target_id: String,
}

struct ProducerTraversal<'s, 'a> {
    inner: SnapshotGraphSource<'a>,
    db: &'s Connection,
    key: &'s str,
    source_set_id: String,
    /// Each document with its producer calls added, and the inner document it was made from.
    documents: BTreeMap<DocumentKey, (Weak<DocumentFacts>, Arc<DocumentFacts>)>,
}

impl ProducerTraversal<'_, '_> {
    /// The selected producer calls with an owner that `filter` keeps, in source order.
    fn calls(&self, sql: &str, values: impl rusqlite::Params) -> Result<Vec<ProducerCall>> {
        let mut statement = self.db.prepare_cached(sql)?;
        let mut rows = statement.query(values)?;
        let mut calls = Vec::new();
        while let Some(row) = rows.next()? {
            let offset = |at| -> Result<usize> { Ok(usize::try_from(row.get::<_, i64>(at)?)?) };
            calls.push(ProducerCall {
                language: row.get(0)?,
                path: row.get(1)?,
                range: crate::native_records::Range {
                    start: offset(2)?,
                    end: offset(3)?,
                },
                owner: id_codec::decode_sid(&row.get::<_, Vec<u8>>(4)?)?,
                target: DocumentKey {
                    source_set_id: self.source_set_id.clone(),
                    language: row.get(5)?,
                    path: row.get(6)?,
                },
                target_id: id_codec::decode_sid(&row.get::<_, Vec<u8>>(7)?)?,
            });
        }
        Ok(calls)
    }

    /// `document` with its producer calls, when its producer covers it.
    fn with_producer_calls(&self, document: &DocumentFacts) -> Result<DocumentFacts> {
        let mut document = document.clone();
        let Some(semantic) = &mut document.semantic else {
            return Ok(document);
        };
        let calls = self.calls(
            "SELECT c.language,c.path,r.start_byte,r.end_byte,r.owner_id,r.target_language,r.target_path,r.target_id \
             FROM semantic_coverage c CROSS JOIN semantic_producer_references r ON r.payload_id=c.payload_id \
             WHERE c.revision_id=?1 AND c.producer_id=?2 AND c.language=?3 AND c.path=?4 AND c.selected=1 \
             AND r.is_call=1 AND r.owner_id IS NOT NULL ORDER BY r.start_byte,r.end_byte,r.target_id",
            params![
                self.key,
                semantic.coverage.producer_id,
                document.key.language,
                document.key.path
            ],
        )?;
        let revision_id = document.native_provenance.revision_id.clone();
        let content_hash = document.native_provenance.content_hash.clone();
        let proof = sem::Provenance {
            id: format!("{TAG}{}", document.key.path),
            producer_id: semantic.coverage.producer_id.clone(),
            document: document.key.clone(),
            revision_id: revision_id.clone(),
            content_hash: content_hash.clone(),
            evidence_kind: sem::EvidenceKind::SemanticReference,
            basis: None,
            freshness: sem::Freshness::Fresh,
            derived_from: None,
        };
        let shared = Arc::new(document.key.clone());
        let revision: Arc<str> = revision_id.as_str().into();
        let native_proof: Arc<str> = document.native_provenance.id.as_str().into();
        for call in calls {
            let siblings = document.calls.entry(call.owner.clone()).or_default();
            let id = format!(
                "{TAG}{}:{}:{}:{}",
                call.path, call.range.start, call.range.end, call.target_id
            );
            siblings.push(crate::native_records::Call {
                id: id.clone(),
                owner_syntax_id: call.owner,
                ordinal: siblings.len(),
                document: shared.clone(),
                revision_id: revision.clone(),
                range: call.range.clone(),
                callee_range: Some(call.range.clone()),
                spelling: None,
                region_ids: Vec::new(),
                provenance_id: native_proof.clone(),
            });
            semantic.call_bindings.push(sem::CallBinding {
                call_id: Some(id.clone()),
                join: sem::Join {
                    anchor: sem::MeasuredAnchor {
                        document: document.key.clone(),
                        revision_id: revision_id.clone(),
                        content_hash: content_hash.clone(),
                        range: call.range,
                        kind: sem::JoinKind::Callee,
                    },
                    status: sem::JoinStatus::Exact,
                    candidate_ids: vec![id],
                    diagnostic: None,
                },
                resolution: sem::Resolution::Resolved,
                declared_target: Some(sem::Target::Internal {
                    syntax_id: call.target_id,
                    document: call.target,
                    revision_id: revision_id.clone(),
                }),
                candidates: Vec::new(),
                dispatch: sem::Dispatch::Direct,
                possible_dispatch: Vec::new(),
                possible_dispatch_complete: false,
                stale_target: Some(false),
                provenance_id: proof.id.clone(),
            });
        }
        semantic.provenance.insert(proof.id.clone(), proof);
        Ok(document)
    }
}

impl GraphSource for ProducerTraversal<'_, '_> {
    fn visit_incoming(
        &mut self,
        target: &crate::native_records::Declaration,
        admit: &mut IncomingFilter<'_>,
        visit: &mut IncomingVisitor<'_>,
    ) -> Result<()> {
        self.inner.visit_incoming(target, admit, visit)?;
        let id = id_codec::encode_sid(&target.syntax_id)
            .context(SelectedIntegrity("invalid traversal target ID".into()))?;
        let calls = self.calls(
            "SELECT c.language,c.path,r.start_byte,r.end_byte,r.owner_id,r.target_language,r.target_path,r.target_id \
             FROM semantic_producer_references r INDEXED BY semantic_producer_references_target \
             CROSS JOIN semantic_coverage c ON c.payload_id=r.payload_id AND c.revision_id=?1 \
             WHERE r.target_id=?2 AND r.target_language=?3 AND r.target_path=?4 AND c.selected=1 \
             AND r.is_call=1 AND r.owner_id IS NOT NULL ORDER BY c.path,r.start_byte,r.end_byte",
            params![self.key, id, target.document.language, target.document.path],
        )?;
        for call in calls {
            self.check_work()?;
            let key = DocumentKey {
                source_set_id: self.source_set_id.clone(),
                language: call.language.clone(),
                path: call.path.clone(),
            };
            let role = self.declaration_role(&key, &call.owner)?;
            if !admit(&key.path, role) {
                continue;
            }
            let document = self.document(&key)?;
            let call_id = format!(
                "{TAG}{}:{}:{}:{}",
                call.path, call.range.start, call.range.end, call.target_id
            );
            let Some(ordinal) = document
                .calls
                .get(&call.owner)
                .and_then(|calls| calls.iter().position(|call| call.id == call_id))
            else {
                // Another producer's row, which the document's selected producer lacks.
                continue;
            };
            let site = IncomingSite {
                document: key,
                caller_id: call.owner,
                role,
                call_id,
                ordinal,
                projection: document.projection.clone(),
                semantic: document.semantic.clone(),
            };
            visit(self, &site)?;
        }
        Ok(())
    }

    fn document(&mut self, key: &DocumentKey) -> Result<Arc<DocumentFacts>> {
        let inner = self.inner.document(key)?;
        if let Some((from, document)) = self.documents.get(key)
            && from.as_ptr() == Arc::as_ptr(&inner)
        {
            return Ok(document.clone());
        }
        let document = Arc::new(self.with_producer_calls(&inner)?);
        self.documents
            .insert(key.clone(), (Arc::downgrade(&inner), document.clone()));
        Ok(document)
    }

    fn snapshot(&self) -> &GraphSnapshot {
        self.inner.snapshot()
    }
    fn producer_languages(&mut self, producer_id: &str) -> Result<Option<BTreeSet<String>>> {
        self.inner.producer_languages(producer_id)
    }
    fn default_producers(&mut self) -> Result<Option<DefaultProducers>> {
        self.inner.default_producers()
    }
    fn locate(&mut self, syntax_id: &str) -> Result<Option<DocumentKey>> {
        self.inner.locate(syntax_id)
    }
    fn projection_endpoint(
        &mut self,
        projection: &crate::model::SemanticProjection,
        producer: &str,
        document: &DocumentKey,
    ) -> Result<Option<crate::graph_query::BoundaryReason>> {
        self.inner
            .projection_endpoint(projection, producer, document)
    }
    fn declaration_proofs(
        &mut self,
        key: &DocumentKey,
        syntax_id: &str,
    ) -> Result<Option<Vec<sem::Provenance>>> {
        self.inner.declaration_proofs(key, syntax_id)
    }
    fn declaration_role(
        &mut self,
        key: &DocumentKey,
        syntax_id: &str,
    ) -> Result<crate::native_records::DeclarationRole> {
        self.inner.declaration_role(key, syntax_id)
    }
    fn history(&mut self, key: &DocumentKey, syntax_id: &str) -> Result<Option<Arc<HistoryFacts>>> {
        self.inner.history(key, syntax_id)
    }
    fn names_declaration(&mut self, call: &crate::native_records::Call) -> Result<bool> {
        self.inner.names_declaration(call)
    }
    fn check(&mut self) -> Result<()> {
        self.inner.check()
    }
    fn check_work(&mut self) -> Result<()> {
        self.inner.check_work()
    }
}

impl EvidenceResponse {
    /// `query`'s graph, with or without producer calls, its expansion under `soft` and its
    /// unmeasured probe under `hard`, both from now.
    pub fn measure_producer_traversal(
        &self,
        query: &GraphQuery,
        direction: GraphDirection,
        with_producer_calls: bool,
        soft: Duration,
        hard: Duration,
    ) -> Result<Traversal> {
        let start = Instant::now();
        let mut expand = || {
            if start.elapsed() >= soft {
                return Err(crate::graph_query::GraphBudget.into());
            }
            Ok(())
        };
        let selected = self.selected(None)?;
        let requested = self.graph_request(query, direction, &selected)?;
        let inner = self.graph_source(
            &requested,
            &selected,
            &mut expand,
            direction == GraphDirection::Callers,
        );
        let outcome = if with_producer_calls {
            evaluate(
                &requested,
                &mut ProducerTraversal {
                    db: &self.db,
                    key: &selected.key,
                    source_set_id: requested.source_set_id.clone(),
                    documents: BTreeMap::new(),
                    inner,
                },
            )?
        } else {
            let mut inner = inner;
            evaluate(&requested, &mut inner)?
        };
        let result = outcome.map_err(|error| anyhow::anyhow!("{error}"))?;
        let expansion_micros = start.elapsed().as_micros();
        let mut check = || {
            ensure!(start.elapsed() < hard, "deadline_exceeded");
            Ok(())
        };
        let gaps = self.mcp_graph_unmeasured(&result, selected.pin, &mut check);
        let partial = match gaps {
            Ok(gaps) => Some(result.scoped(&(&gaps).into()).0),
            Err(error) if error.to_string().contains("deadline_exceeded") => None,
            Err(error) => return Err(error),
        };
        Ok(Traversal {
            nodes: result.nodes.len(),
            edges: result.edges.len(),
            producer_edges: result
                .edges
                .iter()
                .filter(|edge| edge.call.id.starts_with(TAG))
                .count(),
            interrupted: result.interrupted.is_some(),
            partial,
            truncated: result.truncated,
            expansion_micros,
        })
    }

    /// The `limit` declarations with the most selected producer calls: as owners for
    /// `Callees`, as targets for `Callers`.
    pub fn most_producer_calls(
        &self,
        direction: GraphDirection,
        limit: usize,
    ) -> Result<Vec<(String, String, i64)>> {
        let selected = self.selected(None)?;
        let (id, path) = match direction {
            GraphDirection::Callees => ("r.owner_id", "c.path"),
            GraphDirection::Callers => ("r.target_id", "r.target_path"),
        };
        self.db
            .prepare(&format!(
                "SELECT {id},{path},count(*) n FROM semantic_coverage c \
                 CROSS JOIN semantic_producer_references r ON r.payload_id=c.payload_id \
                 WHERE c.revision_id=?1 AND c.selected=1 AND r.is_call=1 AND r.owner_id IS NOT NULL \
                 GROUP BY {id},{path} ORDER BY n DESC,{path},{id} LIMIT ?2"
            ))?
            .query_map(params![selected.key, i64::try_from(limit)?], |row| {
                Ok((row.get::<_, Vec<u8>>(0)?, row.get(1)?, row.get(2)?))
            })?
            .map(|row| {
                let (id, path, count) = row?;
                Ok((id_codec::decode_sid(&id)?, path, count))
            })
            .collect()
    }
}
