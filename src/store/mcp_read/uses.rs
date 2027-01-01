//! #1966: the uses of a function that its callers by name leave out, as the type checker
//! resolved them: passed as a value, imported, re-exported, or called by another name.
use super::{
    call_targets::{NewCall, is_new},
    *,
};

/// One resolved use, by evidence that its file still matches.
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
    /// The evidence is current. If it isn't (#2046), it named a declaration with the function's
    /// syntax ID when it was made, and proves nothing now.
    pub fresh: bool,
    /// The use is in JavaScript and the declaration in TypeScript, and there is also a JavaScript
    /// twin, which the use may mean when it runs (#2005).
    pub twin: bool,
}

/// The uses of one declaration in the files a read selects.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct McpUses {
    /// The window's rows: imports last, production code before tests, then by path and position.
    pub rows: Vec<McpUse>,
    /// The position of the first of `rows`.
    pub offset: usize,
    /// Every use, in the window or not.
    pub total: usize,
    /// There are more uses than the reference site bound, so none is listed or counted.
    pub too_many: bool,
    /// The uses of `total` that aren't by fresh evidence (#2046).
    pub older: usize,
    /// The selected files of the languages that can use the function which have no type checker
    /// evidence for their current text, or whose evidence was cut short.
    pub unchecked_files: usize,
    /// A selected file has no usable evidence, but as imported it had a use that the callers
    /// by name don't list (#2088).
    pub left_out: bool,
    /// The `impl` block of a Rust method.
    pub container: Option<Declaration>,
    /// The function's file only declares it, and its body is elsewhere (#2005). Not said of
    /// another declaration.
    pub only_declared: bool,
    /// For a variable (#2059): whether a use in its own file, and one in another file, can only run
    /// its one body. The reader of the variable's file sets it.
    pub constant: [bool; 2],
}

/// Whether the reference `r` of the declaration `?3` of language `?5` at path `?6` is a settled use.
const SETTLED_USE: &str = "r.site='use' AND r.resolution='resolved'
          AND r.declared_internal_language=?5 AND r.declared_internal_path=?6
          AND NOT EXISTS (SELECT 1 FROM semantic_reference_roles o WHERE o.payload_id=r.payload_id
            AND o.reference_id=r.reference_id AND o.role='definition')";

/// The places of the settled uses of the declaration `?3` of language `?5` at path `?6` by the
/// selected evidence of the files at the paths `?4`, one file after the other, without reading the
/// evidence of files that have none (#2160). A producer's row (#1690) at the same place isn't
/// listed beside it: its reader leaves out a row that a resolved reference to the same target
/// already proves.
///
/// Only the files with a use are collected first. The places aren't sorted or collected, and what
/// a row says isn't read, so counting up to a bound costs little.
pub(crate) fn places_sql() -> String {
    format!(
        "{TARGET_PAYLOADS}
        SELECT m.vid,m.source_set,m.language,m.path,m.reading,m.tuple_id,m.basis_pin IS NULL,
            r.rowid,r.start_byte,r.end_byte,m.basis_pin IS NOT NULL AND m.source_pending IS NULL
        FROM payloads m
        CROSS JOIN semantic_references r INDEXED BY semantic_references_target
            ON r.declared_internal_syntax_id=?3 AND r.payload_id=m.payload_id
        WHERE {SETTLED_USE}"
    )
}

/// The settled uses of the declaration `?3` in the files `?4`, by the evidence that the revision
/// `?1` selects, as it was imported: at the first revision that selects the same batch. Retention
/// keeps that one as long as the head selects the batch.
fn left_out_sql() -> String {
    format!(
        "WITH imported AS MATERIALIZED (
            SELECT producer.key AS language,s.producer_id,
                (SELECT first.revision_id FROM semantic_revision_raw_selections first
                 JOIN native_revisions n ON n.id=first.revision_id
                 WHERE first.batch_id=s.batch_id
                 ORDER BY n.published_index_revision LIMIT 1) AS revision_id
            FROM json_each(?2) producer
            CROSS JOIN semantic_revision_raw_selections s
              ON s.revision_id=?1 AND s.producer_id=producer.value)
        SELECT d.vid,r.owner_id,r.start_byte,r.end_byte
        FROM json_each(?4) file
        CROSS JOIN imported i ON i.language=json_extract(file.value,'$[0]')
        CROSS JOIN semantic_coverage c ON c.revision_id=i.revision_id
          AND c.producer_id=i.producer_id AND c.language=i.language
          AND c.path=json_extract(file.value,'$[1]')
        CROSS JOIN semantic_references r INDEXED BY semantic_references_target
          ON r.declared_internal_syntax_id=?3 AND r.payload_id=c.payload_id
        CROSS JOIN revision_documents d ON d.revision_id=c.revision_id
          AND d.language=c.language AND d.path=c.path
        WHERE {SETTLED_USE}"
    )
}

/// What the use in row `?1` says, by the version `?2` of its file and the coverage `?4` that the
/// revision `?3` reads: what the order and the counts of the list need.
const USE_SQL: &str = "SELECT r.owner_id,owner.role,f.freshness,
        r.syntax IS 0 OR EXISTS (SELECT 1 FROM semantic_reference_roles o
            WHERE o.payload_id=r.payload_id AND o.reference_id=r.reference_id
            AND o.role='import'),
        r.syntax IS 1
    FROM semantic_references r
    LEFT JOIN native_version_declarations owner ON owner.vid=?2 AND owner.syntax_id=r.owner_id
    LEFT JOIN semantic_provenance p ON p.payload_id=r.payload_id AND p.ordinal=r.provenance_ordinal
    LEFT JOIN semantic_coverage_freshness f ON f.revision_id=?3 AND f.tuple_id=?4
      AND f.basis_id=p.basis_id
    WHERE r.rowid=?1";

/// Whether the producer marks the use in row `?1` as a call.
const PRODUCER_CALL_SQL: &str = "SELECT EXISTS (SELECT 1 FROM semantic_reference_roles o
        WHERE o.payload_id=r.payload_id AND o.reference_id=r.reference_id AND o.role='call')
      OR EXISTS (SELECT 1 FROM semantic_producer_references c
        WHERE c.payload_id=r.payload_id AND c.start_byte=r.start_byte AND c.end_byte=r.end_byte
        AND c.target_language=r.declared_internal_language
        AND c.target_path=r.declared_internal_path
        AND c.target_id=r.declared_internal_syntax_id AND c.is_call)
    FROM semantic_references r WHERE r.rowid=?1";

/// Whether one of the JavaScript files `?2` is in the revision `?1`, or in one that the evidence of
/// the JavaScript file `?3` was made from: the capture of the batch of its producer, by language in
/// `?4`, and, if a delta inherits `?3`, also its base's (#2005).
const TWIN_SQL: &str = "SELECT EXISTS (SELECT 1 FROM revision_documents
        WHERE revision_id=?1 AND language='javascript' AND path IN (SELECT value FROM json_each(?2)))
      OR EXISTS (SELECT 1 FROM semantic_revision_raw_selections s
        CROSS JOIN revision_documents d ON d.language='javascript'
          AND d.path IN (SELECT value FROM json_each(?2))
          AND d.revision_id IN (s.captured_pin,CASE WHEN EXISTS (
            SELECT 1 FROM semantic_raw_inherited i WHERE i.batch_id=s.batch_id
              AND i.language='javascript' AND i.path=?3) THEN s.base_captured_pin END)
        WHERE s.revision_id=?1
          AND s.producer_id=(SELECT value FROM json_each(?4) WHERE key='javascript'))";

/// A file with uses, as the selected evidence reads it.
struct UsingFile {
    vid: i64,
    document: DocumentKey,
    reading: String,
    tuple: i64,
    /// The evidence is about the current text.
    current: bool,
}

/// Where a use is, without what it says.
struct Place {
    file: std::rc::Rc<UsingFile>,
    row: i64,
    range: (i64, i64),
}

/// The files of the languages `?3` whose selected evidence is about their current text, and in the
/// last column whether it was not cut short. In JavaScript and TypeScript it then also has no
/// `other` gap: such a gap is a use that Trellis has no place for, whose target nobody knows
/// (#1979). A file whose disposition is missing (the column before) comes along whatever its
/// evidence says, so its reader can fail.
fn checked_files_sql() -> String {
    format!(
        "{REFERENCE_PAYLOADS}
        SELECT m.source_set,m.language,m.path,m.basis_pin IS NOT NULL AND m.source_pending IS NULL,
            coalesce(rp.capped,rt.capped,0)=0 AND coalesce(rp.omitted,rt.omitted,0)=0
              AND (m.language NOT IN ('javascript','typescript')
                OR coalesce(rp.other,rt.other,0)=0)
        FROM payloads m
        LEFT JOIN semantic_coverage_reasons rp ON rp.payload_id=m.payload_id
        LEFT JOIN semantic_coverage_reasons rt ON rt.tuple_id=m.tuple_id
        WHERE m.language IN (SELECT value FROM json_each(?3))
          AND ((m.basis_pin IS NOT NULL AND m.source_pending IS NULL)
            OR NOT EXISTS (SELECT 1 FROM semantic_coverage_freshness f
                WHERE f.revision_id=m.reading AND f.tuple_id=m.tuple_id
                  AND f.freshness='stale'))"
    )
}

impl EvidenceResponse {
    /// The uses of `subject` in `documents` that its callers by name, `native`, leave out, without
    /// the calls that `native` proves to have another target. More uses than the reference site
    /// bound leave every page without any (`too_many`), since the callers are an answer without
    /// them. Only a file with a use in `window` is read.
    pub fn mcp_uses(
        &self,
        pin: IndexPin,
        subject: &Declaration,
        documents: &BTreeSet<DocumentKey>,
        native: &McpNativeIncoming,
        window: ReferenceWindow,
        check: &mut dyn FnMut() -> Result<()>,
    ) -> Result<McpUses> {
        check()?;
        let selected = self.selected(Some(pin))?;
        // The SQL work itself stops at the deadline.
        let mut uses = self.search_read(check, |check| {
            self.selected_uses(&selected, subject, documents, native, window, check)
        })?;
        // `constant` has this for a variable, and nothing else has a body.
        if !uses.rows.is_empty()
            && &*subject.document.language == "typescript"
            && matches!(&*subject.kind, "function" | "method" | "constructor")
        {
            let (_, source) = self.producer_call_source(&selected, &subject.document)?;
            let ambient =
                crate::source_shapes::ambient_ranges(&subject.document.path, &source.bytes)?;
            uses.only_declared =
                crate::source_shapes::declares_only(subject, &source.bytes, &ambient);
        }
        let twins = crate::semantic_records::javascript_twins(&subject.document.path);
        let twins = serde_json::to_string(&twins)?;
        let producers = reference_producers(&self.db, &selected, None)?;
        for rows in uses.rows.chunk_by_mut(|a, b| a.document == b.document) {
            check()?;
            let document = rows[0].document.clone();
            // For a path that has no twins, the list is empty.
            let twin = document.language == "javascript"
                && self
                    .db
                    .prepare_cached(TWIN_SQL)?
                    .query_row([&selected.key, &twins, &document.path, &producers], |row| {
                        row.get(0)
                    })?;
            let (scope, source) = self.producer_call_source(&selected, &document)?;
            let keys = self.mcp_document_lookup_keys(&selected, &scope, Some(&source.bytes))?;
            let closures = self.mcp_document_closures(&scope)?;
            for found in rows.iter_mut() {
                let owner = &found.owner_id;
                found.twin = twin;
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
        native: &McpNativeIncoming,
        window: ReferenceWindow,
        check: &mut dyn FnMut() -> Result<()>,
    ) -> Result<McpUses> {
        let languages = crate::semantic_records::language_group(&subject.document.language);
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
        let unusable;
        (uses.unchecked_files, unusable) = self.unchecked_files(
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
        let places = self.use_places(
            (selected, &producers),
            subject,
            (&documents, &paths),
            native,
            limit.saturating_add(1),
            check,
        )?;
        if places.len() > limit {
            uses.too_many = true;
            return Ok(uses);
        }
        uses.left_out = self.left_out(
            selected,
            &producers,
            subject,
            &native.names,
            &unusable,
            check,
        )?;
        let mut found = Vec::new();
        for place in places {
            check()?;
            if let Some(read) = self.read_use(&place)? {
                uses.older += usize::from(!read.fresh);
                found.push((place, read));
            }
        }
        uses.total = found.len();
        fn order((_, found): &(Place, McpUse)) -> impl Ord + '_ {
            let document = &found.document;
            (
                (found.import, found.role == "test"),
                (&*document.path, &*document.language),
                (found.range.start, found.range.end),
            )
        }
        found.sort_by(|a, b| order(a).cmp(&order(b)));
        // A function's calls have no index by place, so each function's are read once.
        let mut measured: BTreeMap<(i64, String), BTreeSet<(i64, i64)>> = BTreeMap::new();
        for (place, mut found) in found.into_iter().skip(window.offset).take(window.limit) {
            check()?;
            let owner = (place.file.vid, found.owner_id.clone());
            if !measured.contains_key(&owner) {
                let calls = self.measured_callees(&owner)?;
                measured.insert(owner.clone(), calls);
            }
            found.call = measured[&owner].contains(&place.range)
                || self
                    .db
                    .prepare_cached(PRODUCER_CALL_SQL)?
                    .query_row([place.row], |row| row.get(0))?;
            found.maybe_call &= !found.call && !found.import;
            uses.rows.push(found);
        }
        Ok(uses)
    }

    /// The places of the measured names that the function `owner` calls, in its file's version.
    fn measured_callees(&self, (vid, owner): &(i64, String)) -> Result<BTreeSet<(i64, i64)>> {
        let owner = id_codec::encode_sid(owner)
            .ok_or_else(|| self.corrupt_evidence("store_unavailable: using function ID"))?;
        Ok(self
            .db
            .prepare_cached(
                "SELECT callee_start,callee_end FROM native_version_calls
                 WHERE vid=?1 AND owner_syntax_id=?2 AND callee_start IS NOT NULL",
            )?
            .query_map(params![vid, owner], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?)
    }

    /// Whether one of the files `unusable` had a use of `subject` in its evidence as imported,
    /// other than a call that its callers by `names` list.
    fn left_out(
        &self,
        selected: &ReadRevision,
        producers: &str,
        subject: &Declaration,
        names: &[String],
        unusable: &BTreeSet<&DocumentKey>,
        check: &mut dyn FnMut() -> Result<()>,
    ) -> Result<bool> {
        if unusable.is_empty() {
            return Ok(false);
        }
        let files: Vec<_> = unusable
            .iter()
            .map(|file| [&*file.language, &*file.path])
            .collect();
        let mut statement = self.db.prepare_cached(&left_out_sql())?;
        let mut uses = statement.query(params![
            selected.key,
            producers,
            self.used_id(subject)?,
            serde_json::to_string(&files)?,
            subject.document.language,
            subject.document.path
        ])?;
        // As for the listed uses, each function's calls are read once, and each file's text. The
        // uses come file by file, so only one file's are kept.
        let mut listed: BTreeMap<Vec<u8>, BTreeSet<(i64, i64)>> = BTreeMap::new();
        let (mut file, mut text) = (None, None);
        while let Some(row) = uses.next()? {
            check()?;
            let (vid, owner): (i64, Vec<u8>) = (row.get(0)?, row.get(1)?);
            if file != Some(vid) {
                file = Some(vid);
                listed.clear();
                text = None;
            }
            if !listed.contains_key(&owner) {
                let calls = self.calls_by_name(vid, &owner, names, &mut text, check)?;
                listed.insert(owner.clone(), calls);
            }
            if !listed[&owner].contains(&(row.get(2)?, row.get(3)?)) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// The places of the names in the function `owner`, of a file's version, whose calls the
    /// callers by `names` list: by the first any call, and by the second, a constructor's class,
    /// a `new` call (#2006). `text` keeps the version's text for its next function.
    fn calls_by_name(
        &self,
        vid: i64,
        owner: &[u8],
        names: &[String],
        text: &mut Option<Vec<u8>>,
        check: &mut dyn FnMut() -> Result<()>,
    ) -> Result<BTreeSet<(i64, i64)>> {
        let mut statement = self.db.prepare_cached(
            "SELECT callee_start,callee_end,start_byte,callee_lookup_key=?3
             FROM native_version_calls
             WHERE vid=?1 AND owner_syntax_id=?2 AND callee_start IS NOT NULL
               AND +callee_lookup_key IN (?3,?4)",
        )?;
        let mut calls = statement.query(params![vid, owner, names.first(), names.get(1)])?;
        let mut places = BTreeSet::new();
        while let Some(call) = calls.next()? {
            check()?;
            let (start, end) = (call.get(0)?, call.get(1)?);
            if !call.get::<_, bool>(3)? {
                if text.is_none() {
                    let sql = "SELECT source_bytes FROM document_versions WHERE vid=?1";
                    let mut statement = self.db.prepare_cached(sql)?;
                    *text = Some(statement.query_row([vid], |row| row.get(0))?);
                }
                let before = usize::try_from(call.get::<_, i64>(2)?)?..usize::try_from(start)?;
                let before = text.as_ref().and_then(|text| text.get(before));
                let before = before.ok_or_else(|| {
                    self.corrupt_evidence("store_unavailable: earlier call outside its source")
                })?;
                if is_new(before) == NewCall::No {
                    continue;
                }
            }
            places.insert((start, end));
        }
        Ok(places)
    }

    /// The stored form of the syntax ID that the uses of `subject` name.
    fn used_id(&self, subject: &Declaration) -> Result<Vec<u8>> {
        id_codec::encode_sid(&subject.syntax_id)
            .ok_or_else(|| self.corrupt_evidence("store_unavailable: used function ID"))
    }

    /// How many of the files `files` have no evidence that is usable and wasn't cut short, and
    /// which have no usable evidence at all. `paths` are theirs.
    fn unchecked_files<'a>(
        &self,
        selected: &ReadRevision,
        producers: &str,
        languages: &[&str],
        files: BTreeSet<&'a DocumentKey>,
        paths: &str,
        check: &mut dyn FnMut() -> Result<()>,
    ) -> Result<(usize, BTreeSet<&'a DocumentKey>)> {
        let (mut unusable, mut cut_short) = (files, 0);
        let mut statement = self.db.prepare_cached(&checked_files_sql())?;
        let mut checked = statement.query(params![
            selected.key,
            producers,
            serde_json::to_string(languages)?,
            paths
        ])?;
        while let Some(row) = checked.next()? {
            check()?;
            self.check_reference_dispositions(row.get(3)?, false)?;
            let usable = unusable.remove(&DocumentKey {
                source_set_id: row.get(0)?,
                language: row.get(1)?,
                path: row.get(2)?,
            });
            cut_short += usize::from(usable && !row.get::<_, bool>(4)?);
        }
        Ok((unusable.len() + cut_short, unusable))
    }

    /// The first `most` places of uses in `documents`, at `paths`, that `native` neither lists
    /// as a call nor proves to call another target.
    fn use_places(
        &self,
        (selected, producers): (&ReadRevision, &str),
        subject: &Declaration,
        (documents, paths): (&BTreeSet<&DocumentKey>, &str),
        native: &McpNativeIncoming,
        most: usize,
        check: &mut dyn FnMut() -> Result<()>,
    ) -> Result<Vec<Place>> {
        let mut calls: BTreeMap<&DocumentKey, BTreeSet<(i64, i64)>> = BTreeMap::new();
        let listed = native.relation.calls.iter().filter_map(|call| {
            let range = call.call.callee_range.as_ref()?;
            Some((&*call.call.document, range))
        });
        let elsewhere = native.proven_elsewhere.iter();
        for (document, range) in
            listed.chain(elsewhere.map(|(document, range)| (&**document, range)))
        {
            calls
                .entry(document)
                .or_default()
                .insert((i64::try_from(range.start)?, i64::try_from(range.end)?));
        }
        let target = self.used_id(subject)?;
        let mut statement = self.db.prepare_cached(&places_sql())?;
        let mut rows = statement.query(params![
            selected.key,
            producers,
            target,
            paths,
            subject.document.language,
            subject.document.path
        ])?;
        let mut places: Vec<Place> = Vec::new();
        let mut file: Option<std::rc::Rc<UsingFile>> = None;
        while places.len() < most
            && let Some(row) = rows.next()?
        {
            check()?;
            // Without it nothing says that the evidence is about the file's current text.
            self.check_reference_dispositions(row.get(10)?, false)?;
            let (vid, tuple): (i64, i64) = (row.get(0)?, row.get(5)?);
            let file = match &mut file {
                Some(file) if (file.vid, file.tuple) == (vid, tuple) => &*file,
                file => file.insert(std::rc::Rc::new(UsingFile {
                    vid,
                    document: DocumentKey {
                        source_set_id: row.get(1)?,
                        language: row.get(2)?,
                        path: row.get(3)?,
                    },
                    reading: row.get(4)?,
                    tuple,
                    current: row.get(6)?,
                })),
            };
            let range = (row.get(8)?, row.get(9)?);
            let called = calls.get(&file.document);
            if documents.contains(&file.document)
                && !called.is_some_and(|called| called.contains(&range))
            {
                places.push(Place {
                    file: file.clone(),
                    row: row.get(7)?,
                    range,
                });
            }
        }
        Ok(places)
    }

    /// What the use at `place` says, without whether it is a call, or `None` by
    /// evidence that its file no longer matches.
    fn read_use(&self, place: &Place) -> Result<Option<McpUse>> {
        let file = &place.file;
        let mut statement = self.db.prepare_cached(USE_SQL)?;
        let mut rows = statement.query(params![place.row, file.vid, file.reading, file.tuple])?;
        let row = rows
            .next()?
            .ok_or_else(|| self.corrupt_evidence("store_unavailable: use absent"))?;
        let fresh = match row.get::<_, Option<String>>(2)?.as_deref() {
            // An older basis never proves the current text (#620). Its own freshness still says
            // that the file is the one its evidence is about.
            Some("fresh") => file.current,
            Some("possiblyStale") => false,
            // A selected proof always has its freshness.
            None => {
                return Err(self.corrupt_evidence("store_unavailable: use without its freshness"));
            }
            _ => return Ok(None),
        };
        Ok(Some(McpUse {
            document: file.document.clone(),
            range: crate::native_records::Range {
                start: usize::try_from(place.range.0)?,
                end: usize::try_from(place.range.1)?,
            },
            lines: None,
            owner_id: id_codec::decode_sid(&row.get::<_, Vec<u8>>(0)?)?,
            role: row.get::<_, Option<String>>(1)?.ok_or_else(|| {
                self.corrupt_evidence("store_unavailable: use without its declaration")
            })?,
            caller_lookup_key: None,
            in_closure: false,
            call: false,
            import: row.get(3)?,
            maybe_call: row.get(4)?,
            fresh,
            twin: false,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::TWIN_SQL;

    /// The twin counts in the head, in the capture of the evidence's own producer, and in that of
    /// its base for a file that a delta inherits. Another producer's capture says nothing (#2005).
    #[test]
    fn a_twin_counts_where_the_evidence_is_from() {
        let db = rusqlite::Connection::open_in_memory().unwrap();
        db.execute_batch(
            "CREATE TABLE revision_documents(revision_id,language,path);
             CREATE TABLE semantic_revision_raw_selections(
                 revision_id,producer_id,batch_id,captured_pin,base_captured_pin);
             CREATE TABLE semantic_raw_inherited(batch_id,language,path);
             INSERT INTO semantic_revision_raw_selections VALUES
                 ('head','typescript',1,'capture','base'),('head','rust',2,'other','otherBase');
             INSERT INTO semantic_raw_inherited VALUES
                 (1,'javascript','inherited.js'),(2,'javascript','use.js');",
        )
        .unwrap();
        for (revision, path, counts) in [
            ("head", "use.js", true),
            ("capture", "use.js", true),
            ("base", "use.js", false),
            ("base", "inherited.js", true),
            ("other", "use.js", false),
            ("otherBase", "use.js", false),
            ("older", "use.js", false),
        ] {
            db.execute("DELETE FROM revision_documents", []).unwrap();
            let twin = "INSERT INTO revision_documents VALUES (?1,'javascript','twin.js')";
            db.execute(twin, [revision]).unwrap();
            let producers = r#"{"javascript":"typescript","rust":"rust"}"#;
            let found: bool = db
                .query_row(
                    TWIN_SQL,
                    ["head", r#"["twin.js"]"#, path, producers],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(found, counts, "{revision} {path}");
        }
    }
}
