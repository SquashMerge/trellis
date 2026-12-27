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
    /// There are more uses than the reference site bound, so none is listed or counted.
    pub too_many: bool,
    /// The uses by evidence that isn't fresh, which are only counted.
    pub older: usize,
    /// The selected files of the languages that can use the function which have no type checker
    /// evidence for their current text, or whose evidence was cut short.
    pub unchecked_files: usize,
    /// The `impl` block of a Rust method.
    pub container: Option<Declaration>,
}

/// The settled uses of the declaration `?3` of language `?5` at path `?6` by the selected
/// evidence of the files at the paths `?4`, found through its own index, one file after the other.
/// A producer's row (#1690) at the same place isn't listed beside it: its reader leaves out a
/// row that a resolved reference to the same target already proves.
///
/// Nothing here sorts or collects, so a reader that stops early leaves the rest unread.
fn uses_sql() -> String {
    format!(
        "{REFERENCE_PAYLOADS}
        SELECT m.source_set,m.language,m.path,r.start_byte,r.end_byte,r.owner_id,owner.role,
            m.basis_pin IS NULL,f.freshness,
            r.syntax IS 0 OR EXISTS (SELECT 1 FROM semantic_reference_roles o
                WHERE o.payload_id=r.payload_id AND o.reference_id=r.reference_id
                AND o.role='import'),
            EXISTS (SELECT 1 FROM semantic_reference_roles o WHERE o.payload_id=r.payload_id
                AND o.reference_id=r.reference_id AND o.role='call')
              OR EXISTS (SELECT 1 FROM semantic_producer_references c
                WHERE c.payload_id=r.payload_id AND c.start_byte=r.start_byte
                AND c.end_byte=r.end_byte AND c.target_language=?5 AND c.target_path=?6
                AND c.target_id=?3 AND c.is_call),
            r.syntax IS NOT 2,m.vid
        FROM payloads m
        CROSS JOIN semantic_references r INDEXED BY semantic_references_target
            ON r.declared_internal_syntax_id=?3 AND r.payload_id=m.payload_id
        LEFT JOIN native_version_declarations owner ON owner.vid=m.vid AND owner.syntax_id=r.owner_id
        LEFT JOIN semantic_provenance p ON p.payload_id=r.payload_id AND p.ordinal=r.provenance_ordinal
        LEFT JOIN semantic_coverage_freshness f ON f.revision_id=m.reading
          AND f.tuple_id=m.tuple_id AND f.basis_id=p.basis_id
        WHERE r.site='use' AND r.resolution='resolved'
          AND r.declared_internal_language=?5 AND r.declared_internal_path=?6
          AND NOT EXISTS (SELECT 1 FROM semantic_reference_roles o WHERE o.payload_id=r.payload_id
            AND o.reference_id=r.reference_id AND o.role='definition')"
    )
}

/// The measured calls of the functions in one file, each function's read once: a function's calls
/// have no index by place.
#[derive(Default)]
struct MeasuredCalls {
    vid: i64,
    /// By function, then by the place of the name called: whether the callers list it by name.
    owners: BTreeMap<Vec<u8>, BTreeMap<(i64, i64), bool>>,
}

impl MeasuredCalls {
    /// Whether the callers by the name `name` list a call at `place`, or `None` for no call.
    fn at(
        &mut self,
        db: &Connection,
        (vid, owner): (i64, Vec<u8>),
        place: (i64, i64),
        name: Option<&str>,
    ) -> Result<Option<bool>> {
        use std::collections::btree_map::Entry;
        if self.vid != vid {
            (self.vid, self.owners) = (vid, BTreeMap::new());
        }
        let calls = match self.owners.entry(owner) {
            Entry::Occupied(calls) => calls.into_mut(),
            Entry::Vacant(entry) => {
                let mut statement = db.prepare_cached(
                    "SELECT callee_start,callee_end,coalesce(callee_lookup_key=?3,0)
                     FROM native_version_calls
                     WHERE vid=?1 AND owner_syntax_id=?2 AND callee_start IS NOT NULL",
                )?;
                let mut calls = BTreeMap::new();
                let mut rows = statement.query(params![vid, entry.key(), name])?;
                while let Some(row) = rows.next()? {
                    *calls.entry((row.get(0)?, row.get(1)?)).or_default() |=
                        row.get::<_, bool>(2)?;
                }
                entry.insert(calls)
            }
        };
        Ok(calls.get(&place).copied())
    }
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
    /// reference site bound leave every page without any (`too_many`), since the callers are an
    /// answer without them. Only a file with a use in `window` is read.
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
        // The SQL work itself stops at the deadline.
        let mut uses = self.search_read(check, |check| {
            self.selected_uses(&selected, subject, documents, window, check)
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

    /// [`Self::mcp_uses`] without what only its listed rows need.
    fn selected_uses(
        &self,
        selected: &ReadRevision,
        subject: &Declaration,
        documents: &BTreeSet<DocumentKey>,
        window: ReferenceWindow,
        check: &mut dyn FnMut() -> Result<()>,
    ) -> Result<McpUses> {
        let languages = using_languages(&subject.document.language);
        let documents: BTreeSet<&DocumentKey> = documents
            .iter()
            .filter(|document| {
                document.source_set_id == subject.document.source_set_id
                    && languages.contains(&document.language.as_str())
            })
            .collect();
        let producers = reference_producers(&self.db, selected, None)?;
        let mut uses = McpUses {
            offset: window.offset,
            unchecked_files: documents.len(),
            ..McpUses::default()
        };
        if documents.is_empty() || producers == "{}" {
            return Ok(uses);
        }
        let paths: BTreeSet<&str> = documents.iter().map(|document| &*document.path).collect();
        let paths = serde_json::to_string(&paths)?;
        uses.unchecked_files = self.unchecked_files(
            selected,
            &producers,
            languages,
            documents.clone(),
            &paths,
            check,
        )?;
        if subject.document.language == "rust" && subject.kind == "method" {
            let scope = v8_native_scope_for(&self.db, &subject.document, selected)?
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
        let limit = crate::references::work::site_limit();
        let mut read = 0;
        self.read_uses(selected, &producers, subject, &paths, check, |found| {
            read += 1;
            uses.too_many = read > limit;
            match found {
                Found::Fresh(found) if documents.contains(&found.document) => uses.rows.push(found),
                Found::Older(document) if documents.contains(&document) => uses.older += 1,
                _ => {}
            }
            Ok(!uses.too_many)
        })?;
        if uses.too_many {
            (uses.rows, uses.older) = (Vec::new(), 0);
        }
        uses.total = uses.rows.len();
        fn order(found: &McpUse) -> impl Ord + '_ {
            let document = &found.document;
            (
                (found.import, found.role == "test"),
                (&*document.path, &*document.language),
                (found.range.start, found.range.end),
            )
        }
        uses.rows.sort_by(|a, b| order(a).cmp(&order(b)));
        uses.rows
            .truncate(window.offset.saturating_add(window.limit));
        uses.rows.drain(..window.offset.min(uses.rows.len()));
        Ok(uses)
    }

    /// How many of the files `unchecked` no usable evidence is about. `paths` are theirs.
    fn unchecked_files(
        &self,
        selected: &ReadRevision,
        producers: &str,
        languages: &[&str],
        mut unchecked: BTreeSet<&DocumentKey>,
        paths: &str,
        check: &mut dyn FnMut() -> Result<()>,
    ) -> Result<usize> {
        let mut statement = self.db.prepare_cached(&checked_files_sql())?;
        let mut checked = statement.query(params![
            selected.key,
            producers,
            serde_json::to_string(languages)?,
            paths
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

    /// Gives `visit` each use in the files at `paths` that the callers don't list by name, until
    /// it returns false.
    fn read_uses(
        &self,
        selected: &ReadRevision,
        producers: &str,
        subject: &Declaration,
        paths: &str,
        check: &mut dyn FnMut() -> Result<()>,
        mut visit: impl FnMut(Found) -> Result<bool>,
    ) -> Result<()> {
        let target = id_codec::encode_sid(&subject.syntax_id)
            .ok_or_else(|| self.corrupt_evidence("store_unavailable: used function ID"))?;
        let (language, path) = (&subject.document.language, &subject.document.path);
        let mut statement = self.db.prepare_cached(&uses_sql())?;
        let mut rows = statement.query(params![
            selected.key,
            producers,
            target,
            paths,
            language,
            path
        ])?;
        let mut calls = MeasuredCalls::default();
        while let Some(row) = rows.next()? {
            check()?;
            let document = DocumentKey {
                source_set_id: row.get(0)?,
                language: row.get(1)?,
                path: row.get(2)?,
            };
            let (start, end): (i64, i64) = (row.get(3)?, row.get(4)?);
            let owner: Vec<u8> = row.get(5)?;
            let measured = calls.at(
                &self.db,
                (row.get(12)?, owner.clone()),
                (start, end),
                subject.lookup_key.as_deref(),
            )?;
            if measured == Some(true) && document.language == *language {
                continue;
            }
            let (current, freshness): (bool, Option<String>) = (row.get(7)?, row.get(8)?);
            match freshness.as_deref() {
                Some("fresh") if current => {}
                // A proof of the current text always has its freshness.
                None if current => {
                    return Err(
                        self.corrupt_evidence("store_unavailable: use without its freshness")
                    );
                }
                _ => {
                    if !visit(Found::Older(document))? {
                        break;
                    }
                    continue;
                }
            }
            let import: bool = row.get(9)?;
            let call = measured.is_some() || row.get(10)?;
            let more = visit(Found::Fresh(McpUse {
                document,
                range: crate::native_records::Range {
                    start: usize::try_from(start)?,
                    end: usize::try_from(end)?,
                },
                lines: None,
                owner_id: id_codec::decode_sid(&owner)?,
                role: row.get::<_, Option<String>>(6)?.ok_or_else(|| {
                    self.corrupt_evidence("store_unavailable: use without its declaration")
                })?,
                caller_lookup_key: None,
                in_closure: false,
                import,
                call,
                maybe_call: row.get::<_, bool>(11)? && !call && !import,
            }))?;
            if !more {
                break;
            }
        }
        Ok(())
    }
}

enum Found {
    Fresh(McpUse),
    Older(DocumentKey),
}
