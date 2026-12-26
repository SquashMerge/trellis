//! #1966: the uses of a function that its callers by name leave out, as the type checker
//! resolved them: passed as a value, imported, re-exported, or called by another name.
use super::*;

/// One resolved use, by fresh evidence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpUse {
    pub document: DocumentKey,
    pub range: crate::native_records::Range,
    pub lines: Option<McpLines>,
    /// The innermost declaration the use is in: the file's module for a use at top level.
    pub owner_id: String,
    pub role: String,
    /// The stable key of the nearest named declaration, where it has one.
    pub caller_lookup_key: Option<String>,
    /// The use is in a closure, whose nearest named function `caller_lookup_key` names.
    pub in_closure: bool,
    /// A call that the callers by name don't list, such as one by an import's other name.
    pub call: bool,
    /// The use is in an import statement, by the producer's role or by Trellis's syntax.
    pub import: bool,
    /// The use may be a call that no evidence marks as one.
    pub maybe_call: bool,
}

/// The uses of one function in the files a read selects.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct McpUses {
    /// The window's rows: imports last, production code before tests, then by path and position.
    pub rows: Vec<McpUse>,
    /// The position of the first of `rows`.
    pub offset: usize,
    /// Every use by fresh evidence, in the window or not.
    pub total: usize,
    /// The uses by evidence that isn't fresh, which are only counted.
    pub older: usize,
    /// The selected files of the languages that can use the function which have no type checker
    /// evidence for their current text, or whose evidence was cut short.
    pub unchecked_files: usize,
    /// The `impl` block of a Rust method.
    pub container: Option<Declaration>,
}

/// The settled uses of the declaration `?3` of language `?5` at path `?6` by the selected
/// evidence, found through its own index. A use is left out when the callers already list it as
/// a measured call of the name `?7` in the function's language. A producer's row (#1690) at the
/// same place isn't listed beside it: its reader leaves out a row that a resolved reference
/// to the same target already proves.
fn uses_sql(limit: bool) -> String {
    let matching = "matching AS (
        SELECT p.*,r.rowid AS fact_row FROM semantic_references r INDEXED BY semantic_references_target
        CROSS JOIN semantic_payloads rp ON rp.payload_id=r.payload_id
        CROSS JOIN payloads p ON p.payload_id=r.payload_id AND p.path=rp.path AND p.language=rp.language
        WHERE r.declared_internal_syntax_id=?3 AND r.site='use' AND r.resolution='resolved'
          AND r.declared_internal_language=?5 AND r.declared_internal_path=?6)";
    if limit {
        return format!(
            "{REFERENCE_PAYLOADS}, {matching}
            SELECT count(*) FROM (SELECT 1 FROM matching LIMIT ?7)"
        );
    }
    format!(
        "{REFERENCE_PAYLOADS}, {matching}
        SELECT m.source_set,m.language,m.path,r.start_byte,r.end_byte,r.owner_id,owner.role,
            m.basis_pin IS NULL AND f.freshness='fresh',
            r.syntax IS 0 OR EXISTS (SELECT 1 FROM semantic_reference_roles o
                WHERE o.payload_id=r.payload_id AND o.reference_id=r.reference_id
                AND o.role='import') AS import,
            EXISTS (SELECT 1 FROM semantic_reference_roles o WHERE o.payload_id=r.payload_id
                AND o.reference_id=r.reference_id AND o.role='call')
              OR EXISTS (SELECT 1 FROM native_version_calls c WHERE c.vid=m.vid
                AND c.owner_syntax_id=r.owner_id
                AND c.callee_start=r.start_byte AND c.callee_end=r.end_byte)
              OR EXISTS (SELECT 1 FROM semantic_producer_references c
                WHERE c.payload_id=r.payload_id AND c.target_id=?3 AND c.is_call
                AND c.start_byte=r.start_byte AND c.end_byte=r.end_byte),
            r.syntax IS NOT 2
        FROM matching m
        JOIN semantic_references r ON r.rowid=m.fact_row
        LEFT JOIN native_version_declarations owner ON owner.vid=m.vid AND owner.syntax_id=r.owner_id
        LEFT JOIN semantic_provenance p ON p.payload_id=r.payload_id AND p.ordinal=r.provenance_ordinal
        LEFT JOIN semantic_coverage_freshness f ON f.revision_id=m.reading
          AND f.tuple_id=m.tuple_id AND f.basis_id=p.basis_id
        WHERE NOT EXISTS (SELECT 1 FROM semantic_reference_roles o WHERE o.payload_id=r.payload_id
            AND o.reference_id=r.reference_id AND o.role='definition')
          AND NOT EXISTS (SELECT 1 FROM native_version_calls c WHERE c.vid=m.vid
            AND c.owner_syntax_id=r.owner_id AND m.language=?5 AND c.callee_lookup_key=?7
            AND c.callee_start=r.start_byte AND c.callee_end=r.end_byte)
        ORDER BY import,owner.role='test',m.path,m.language,r.start_byte,r.end_byte"
    )
}

/// The languages whose code can use a function written in `language` by name.
fn using_languages(language: &str) -> &'static [&'static str] {
    match language {
        "javascript" | "typescript" => &["javascript", "typescript"],
        "java" => &["java"],
        "python" => &["python"],
        "rust" => &["rust"],
        _ => &[],
    }
}

/// The files of the languages `?3` whose selected evidence is about their current text and
/// was not cut short.
fn checked_files_sql() -> String {
    format!(
        "{REFERENCE_PAYLOADS}
        SELECT m.source_set,m.language,m.path FROM payloads m
        LEFT JOIN semantic_coverage_reasons rp ON rp.payload_id=m.payload_id
        LEFT JOIN semantic_coverage_reasons rt ON rt.tuple_id=m.tuple_id
        WHERE m.language IN (SELECT value FROM json_each(?3))
          AND coalesce(rp.capped,rt.capped,0)=0 AND coalesce(rp.omitted,rt.omitted,0)=0
          AND NOT EXISTS (SELECT 1 FROM semantic_coverage_freshness f
            WHERE f.revision_id=m.reading AND f.tuple_id=m.tuple_id AND f.freshness='stale')"
    )
}

impl EvidenceResponse {
    /// The uses of `subject` in `documents` that its callers by name leave out. More of them than the
    /// reference site bound fail `bounded_work`. Only a file with a use in `window` is read.
    pub fn mcp_uses(
        &self,
        pin: IndexPin,
        subject: &Declaration,
        documents: &BTreeSet<DocumentKey>,
        window: ReferenceWindow,
        check: &mut dyn FnMut() -> Result<()>,
    ) -> Result<McpUses> {
        check()?;
        let selected = self.selected(Some(pin))?;
        let producers = reference_producers(&self.db, &selected, None)?;
        let mut uses = McpUses {
            offset: window.offset,
            ..McpUses::default()
        };
        uses.unchecked_files =
            self.unchecked_files(&selected, &producers, subject, documents, check)?;
        if subject.document.language == "rust" && subject.kind == "method" {
            let scope = v8_native_scope_for(&self.db, &subject.document, &selected)?
                .ok_or_else(|| self.corrupt_evidence("store_unavailable: used function's file"))?;
            uses.container = read_native_declarations_v8(&self.db, &scope, None, true)?
                .into_iter()
                .filter(|around| {
                    around.kind == "implementation"
                        && around.range.start <= subject.range.start
                        && subject.range.end <= around.range.end
                })
                .max_by_key(|around| around.range.start);
        }
        self.read_uses(&selected, &producers, subject, check, |found| {
            match found {
                Found::Fresh(found) if documents.contains(&found.document) => {
                    if uses.total >= window.offset && uses.rows.len() < window.limit {
                        uses.rows.push(found);
                    }
                    uses.total += 1;
                }
                Found::Older(document) if documents.contains(&document) => uses.older += 1,
                _ => {}
            }
            Ok(())
        })?;
        for rows in uses.rows.chunk_by_mut(|a, b| a.document == b.document) {
            check()?;
            let document = rows[0].document.clone();
            let (scope, source) = self.producer_call_source(&selected, &document)?;
            let keys = self.mcp_document_lookup_keys(&selected, &scope, Some(&source.bytes))?;
            let closures = self.mcp_document_closures(&scope)?;
            for found in rows.iter_mut() {
                let owner = &found.owner_id;
                found.lines = source.range(&found.range)?;
                found.in_closure = closures.holds(owner);
                found.caller_lookup_key =
                    keys.get(closures.function(owner).unwrap_or(owner)).cloned();
            }
        }
        Ok(uses)
    }

    fn unchecked_files(
        &self,
        selected: &ReadRevision,
        producers: &str,
        subject: &Declaration,
        documents: &BTreeSet<DocumentKey>,
        check: &mut dyn FnMut() -> Result<()>,
    ) -> Result<usize> {
        let languages = using_languages(&subject.document.language);
        let mut unchecked: BTreeSet<&DocumentKey> = documents
            .iter()
            .filter(|document| {
                document.source_set_id == subject.document.source_set_id
                    && languages.contains(&document.language.as_str())
            })
            .collect();
        let mut statement = self.db.prepare_cached(&checked_files_sql())?;
        let mut checked = statement.query(params![
            selected.key,
            producers,
            serde_json::to_string(languages)?,
            None::<&str>
        ])?;
        while let Some(row) = checked.next()? {
            check()?;
            unchecked.remove(&DocumentKey {
                source_set_id: row.get(0)?,
                language: row.get(1)?,
                path: row.get(2)?,
            });
        }
        Ok(unchecked.len())
    }

    fn read_uses(
        &self,
        selected: &ReadRevision,
        producers: &str,
        subject: &Declaration,
        check: &mut dyn FnMut() -> Result<()>,
        mut visit: impl FnMut(Found) -> Result<()>,
    ) -> Result<()> {
        let target = id_codec::encode_sid(&subject.syntax_id)
            .ok_or_else(|| self.corrupt_evidence("store_unavailable: used function ID"))?;
        let (language, path) = (&subject.document.language, &subject.document.path);
        let limit = crate::references::work::site_limit();
        // The read sorts its rows, so their number is bounded first (#1690).
        let matched: i64 = self.db.prepare_cached(&uses_sql(true))?.query_row(
            params![
                selected.key,
                producers,
                target,
                None::<&str>,
                language,
                path,
                i64::try_from(limit.saturating_add(1)).unwrap_or(i64::MAX)
            ],
            |row| row.get(0),
        )?;
        ensure!(
            usize::try_from(matched).unwrap_or(usize::MAX) <= limit,
            "bounded_work: reference site count"
        );
        check()?;
        let mut statement = self.db.prepare_cached(&uses_sql(false))?;
        let mut rows = statement.query(params![
            selected.key,
            producers,
            target,
            None::<&str>,
            language,
            path,
            subject.lookup_key.as_deref()
        ])?;
        while let Some(row) = rows.next()? {
            check()?;
            let document = DocumentKey {
                source_set_id: row.get(0)?,
                language: row.get(1)?,
                path: row.get(2)?,
            };
            if !row.get::<_, Option<bool>>(7)?.unwrap_or(false) {
                visit(Found::Older(document))?;
                continue;
            }
            let (import, call): (bool, bool) = (row.get(8)?, row.get(9)?);
            visit(Found::Fresh(McpUse {
                document,
                range: crate::native_records::Range {
                    start: usize::try_from(row.get::<_, i64>(3)?)?,
                    end: usize::try_from(row.get::<_, i64>(4)?)?,
                },
                lines: None,
                owner_id: id_codec::decode_sid(&row.get::<_, Vec<u8>>(5)?)?,
                role: row.get::<_, Option<String>>(6)?.ok_or_else(|| {
                    self.corrupt_evidence("store_unavailable: use without its declaration")
                })?,
                caller_lookup_key: None,
                in_closure: false,
                import,
                call,
                maybe_call: row.get::<_, bool>(10)? && !call && !import,
            }))?;
        }
        Ok(())
    }
}

enum Found {
    Fresh(McpUse),
    Older(DocumentKey),
}
