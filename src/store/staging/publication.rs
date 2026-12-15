//! Reads the sealed stage's `out_*` rows back as one semantic publication per coverage row.
//! Every family is emitted document-major, so one cursor per family in `ord` order is merged
//! against the coverage rows: memory holds one document, and no per-document index is read.
use super::codec;
use crate::semantic_records as semantic;
use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, Rows};

pub(crate) fn reference_outputs_match(
    conn: &Connection,
    schema: &str,
    doc: Option<i64>,
) -> Result<bool> {
    let scope = if doc.is_some() { "o.doc=?1 AND " } else { "" };
    let authority_scope = if doc.is_some() { "a.doc=?1 AND " } else { "" };
    let coverage_scope = if doc.is_some() { "c.ord=?1 AND " } else { "" };
    let args = doc.as_slice();
    let authority = format!("{schema}out_reference_authority");
    let coverage = format!("{schema}out_coverage");
    let settlement = format!("{schema}out_reference_settlement");
    let tally = format!("{schema}out_settlements");
    for (table, kind, proof) in [
        ("out_producer_references", 1, "o.provenance_id"),
        ("out_reference_regions", 0, "NULL"),
    ] {
        let table = format!("{schema}{table}");
        let matches: bool = conn
            .prepare_cached(&format!(
                "SELECT NOT EXISTS(SELECT 1 FROM {table} o
                 WHERE {scope} NOT EXISTS(SELECT 1 FROM {authority} a
                   WHERE a.kind={kind} AND a.fact_ord=o.ord AND a.doc=o.doc
                   AND a.provenance_id IS {proof} AND a.body=o.body))
                 AND NOT EXISTS(SELECT 1 FROM {authority} a WHERE {authority_scope} a.kind={kind}
                   AND (NOT EXISTS(SELECT 1 FROM {table} o WHERE o.ord=a.fact_ord)
                     OR NOT EXISTS(SELECT 1 FROM {coverage} c WHERE c.ord=a.doc)))"
            ))?
            .query_row(rusqlite::params_from_iter(args), |row| row.get(0))?;
        if !matches {
            return Ok(false);
        }
    }
    conn.prepare_cached(&format!(
        "SELECT NOT EXISTS(SELECT 1 FROM {authority} a WHERE {authority_scope}
          NOT EXISTS(SELECT 1 FROM {settlement} s WHERE s.doc=a.doc))
         AND NOT EXISTS(SELECT 1 FROM {coverage} c WHERE {coverage_scope} c.reference_relevant=1
          AND NOT EXISTS(SELECT 1 FROM {settlement} s WHERE s.doc=c.ord))
         AND NOT EXISTS(SELECT 1 FROM {settlement} a WHERE {authority_scope}
          NOT EXISTS(SELECT 1 FROM {coverage} c JOIN {tally} t ON t.ord=c.ord
            WHERE c.ord=a.doc AND c.reference_relevant=1 AND c.body=a.coverage AND c.provenance IS a.provenance
              AND t.language=c.language AND t.path=c.path AND t.record=a.tally))"
    ))?
    .query_row(rusqlite::params_from_iter(args), |row| row.get(0))
    .map_err(Into::into)
}

/// One family's rows in `ord` order, handed out a document at a time.
struct Family<'s, T> {
    rows: Rows<'s>,
    pending: Option<(i64, T)>,
    last: i64,
    decode: fn(&rusqlite::Row<'_>) -> Result<(i64, T)>,
}

impl<'s, T> Family<'s, T> {
    fn new(rows: Rows<'s>, decode: fn(&rusqlite::Row<'_>) -> Result<(i64, T)>) -> Self {
        Self {
            rows,
            pending: None,
            last: i64::MIN,
            decode,
        }
    }

    fn fill(&mut self) -> Result<()> {
        if self.pending.is_none()
            && let Some(row) = self.rows.next()?
        {
            let (doc, value) = (self.decode)(row)?;
            ensure!(doc >= self.last, "staged output order");
            self.last = doc;
            self.pending = Some((doc, value));
        }
        Ok(())
    }

    /// The rows of coverage document `doc`. A row of an earlier document has no coverage row.
    fn take(&mut self, doc: i64) -> Result<Vec<T>> {
        let mut rows = vec![];
        loop {
            self.fill()?;
            match &self.pending {
                Some((row_doc, _)) if *row_doc == doc => {
                    rows.push(self.pending.take().expect("pending row").1);
                }
                Some((row_doc, _)) => {
                    ensure!(*row_doc > doc, "staged row without coverage");
                    return Ok(rows);
                }
                None => return Ok(rows),
            }
        }
    }

    fn finish(&mut self) -> Result<()> {
        self.fill()?;
        ensure!(self.pending.is_none(), "staged row without coverage");
        Ok(())
    }
}

type RawProvenance = (rusqlite::types::Value, i64, String, String, String);

/// One provenance row with its raw identity fields. Missing identity metadata is a corrupt
/// stage and fails publication, never silently dropping the row and its facts.
fn provenance_row(row: &rusqlite::Row<'_>) -> Result<(i64, RawProvenance)> {
    let claim = |index: usize| -> Result<String> {
        row.get::<_, Option<String>>(index)?
            .ok_or_else(|| anyhow::anyhow!("staged provenance without claim"))
    };
    Ok((
        row.get(0)?,
        (row.get(1)?, row.get(2)?, claim(3)?, claim(4)?, claim(5)?),
    ))
}

fn fact<T: codec::ProvenanceOwned>(row: &rusqlite::Row<'_>) -> Result<(i64, T)> {
    Ok((
        row.get(0)?,
        codec::fact_row(row.get_ref(2)?.as_str()?, row.get_ref(1)?).context("staged output row")?,
    ))
}

fn region(row: &rusqlite::Row<'_>) -> Result<(i64, semantic::ReferenceRegionProof)> {
    Ok((
        row.get(0)?,
        serde_json::from_str(row.get_ref(1)?.as_str()?).context("staged reference proof")?,
    ))
}

// Both identity domains are keyed separately, so publication never materializes the union
// view. A missing identity leaves NULL metadata and fails `provenance_row`.
fn provenance_sql(schema: &str) -> String {
    format!(
        "SELECT p.doc,p.id,p.kind, \
         COALESCE(c.proof_id,w.proof_id), \
         COALESCE(c.record_kind,w.record_kind), \
         COALESCE(c.fact_digest,w.fact_digest) \
         FROM {schema}out_provenance p \
         LEFT JOIN {schema}claims c ON p.claim_id>0 AND c.claim_id=p.claim_id \
         LEFT JOIN {schema}witness_proofs w ON p.claim_id<0 AND w.identity_id=p.claim_id \
         ORDER BY p.ord"
    )
}

/// Calls `each` with the publication of every coverage row, in coverage order. `schema` is
/// the stage's schema prefix: `"stage."` when attached, `""` on the stage connection itself.
pub(crate) fn read_documents_with_references(
    conn: &Connection,
    schema: &str,
    producer: &semantic::Producer,
    each: &mut dyn FnMut(
        semantic::SemanticPublication,
        semantic::ProducerReferenceEvidence,
    ) -> Result<()>,
) -> Result<()> {
    let facts = |table: &str| {
        conn.prepare(&format!(
            "SELECT doc, provenance_id, body FROM {schema}{table} ORDER BY ord"
        ))
    };
    let mut coverage = conn.prepare(&format!(
        "SELECT ord, body, provenance, reference_relevant FROM {schema}out_coverage ORDER BY ord"
    ))?;
    let mut provenance = conn.prepare(&provenance_sql(schema))?;
    let mut symbols = facts("out_symbols")?;
    let mut bindings = facts("out_declaration_bindings")?;
    let mut references = facts("out_references")?;
    let mut calls = facts("out_call_bindings")?;
    let mut relationships = facts("out_type_relationships")?;
    let mut producer_references = facts("out_producer_references")?;
    let mut regions = conn.prepare(&format!(
        "SELECT doc,body FROM {schema}out_reference_regions ORDER BY ord"
    ))?;
    let mut reference_settlement = conn.prepare(&format!(
        "SELECT doc FROM {schema}out_reference_settlement ORDER BY ord"
    ))?;
    let mut reference_authority = conn.prepare(&format!(
        "SELECT doc FROM {schema}out_reference_authority ORDER BY ord"
    ))?;
    let mut provenance = Family::new(provenance.query([])?, provenance_row);
    let mut symbols = Family::new(symbols.query([])?, fact::<semantic::Symbol>);
    let mut bindings = Family::new(bindings.query([])?, fact::<semantic::DeclarationBinding>);
    let mut references = Family::new(references.query([])?, fact::<semantic::Reference>);
    let mut calls = Family::new(calls.query([])?, fact::<semantic::CallBinding>);
    let mut relationships =
        Family::new(relationships.query([])?, fact::<semantic::TypeRelationship>);
    let mut producer_references = Family::new(
        producer_references.query([])?,
        fact::<semantic::ProducerReference>,
    );
    let mut regions = Family::new(regions.query([])?, region);
    let mut reference_settlement =
        Family::new(reference_settlement.query([])?, |row| Ok((row.get(0)?, ())));
    let mut reference_authority =
        Family::new(reference_authority.query([])?, |row| Ok((row.get(0)?, ())));
    let mut rows = coverage.query([])?;
    while let Some(row) = rows.next()? {
        let doc: i64 = row.get(0)?;
        let reference_relevant: bool = row.get(3)?;
        let coverage: semantic::Coverage =
            serde_json::from_str(row.get_ref(1)?.as_str()?).context("staged output row")?;
        let template = row
            .get_ref(2)?
            .as_str_or_null()?
            .map(serde_json::from_str::<semantic::Provenance>)
            .transpose()
            .context("staged output row")?;
        let raw = provenance.take(doc)?;
        ensure!(
            raw.is_empty() || template.is_some(),
            "staged provenance without template"
        );
        let provenance_rows = raw
            .into_iter()
            .map(|(id, kind, proof, record_kind, digest)| {
                codec::provenance_row(
                    template.as_ref().expect("template checked"),
                    (&id).into(),
                    kind,
                    proof,
                    &record_kind,
                    digest,
                )
                .context("staged output row")
            })
            .collect::<Result<Vec<_>>>()?;
        let evidence = semantic::ProducerReferenceEvidence {
            references: producer_references.take(doc)?,
            regions: regions.take(doc)?,
        };
        let authorized = !reference_authority.take(doc)?.is_empty();
        let sealed_reference_settlement = !reference_settlement.take(doc)?.is_empty();
        if (sealed_reference_settlement
            || reference_relevant
            || authorized
            || !evidence.references.is_empty()
            || !evidence.regions.is_empty())
            && !reference_outputs_match(conn, schema, Some(doc))?
        {
            return Err(semantic::ClosureFailure(
                "reference output differs from authenticated settlement",
            )
            .into());
        }
        if !evidence.references.is_empty() {
            let proofs: std::collections::BTreeMap<_, _> = provenance_rows
                .iter()
                .map(|proof| (proof.id.as_str(), proof))
                .collect();
            for row in &evidence.references {
                let proof = proofs
                    .get(row.provenance_id.as_str())
                    .context("staged producer reference without provenance")?;
                ensure!(
                    proof.derived_from.as_ref() == Some(&row.derived_from)
                        && row.derived_from.record_kind == semantic::RecordKind::Occurrence
                        && proof.evidence_kind == semantic::EvidenceKind::SemanticReference
                        && proof.document == row.document
                        && proof.revision_id == row.revision_id
                        && proof.content_hash == row.content_hash,
                    "staged producer reference proof differs from its raw occurrence"
                );
            }
        }
        each(
            semantic::SemanticPublication {
                producers: vec![producer.clone()],
                provenance: provenance_rows,
                symbols: symbols.take(doc)?,
                declaration_bindings: bindings.take(doc)?,
                references: references.take(doc)?,
                call_bindings: calls.take(doc)?,
                type_relationships: relationships.take(doc)?,
                coverage: vec![coverage],
            },
            evidence,
        )?;
    }
    provenance.finish()?;
    symbols.finish()?;
    bindings.finish()?;
    references.finish()?;
    calls.finish()?;
    relationships.finish()?;
    producer_references.finish()?;
    regions.finish()?;
    reference_settlement.finish()?;
    reference_authority.finish()?;
    Ok(())
}

/// The publication statements, for query-plan tests.
#[cfg(feature = "test-support")]
pub(crate) fn statements(schema: &str) -> Vec<String> {
    let mut statements = vec![
        format!(
            "SELECT ord, body, provenance, reference_relevant FROM {schema}out_coverage ORDER BY ord"
        ),
        provenance_sql(schema),
        format!("SELECT doc,body FROM {schema}out_reference_regions ORDER BY ord"),
    ];
    for table in [
        "out_symbols",
        "out_declaration_bindings",
        "out_references",
        "out_call_bindings",
        "out_type_relationships",
        "out_producer_references",
    ] {
        statements.push(format!(
            "SELECT doc, provenance_id, body FROM {schema}{table} ORDER BY ord"
        ));
    }
    statements
}
