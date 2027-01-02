//! The admission driver: descriptor, source pass, coverage pass, artifact copy and streamed
//! decode, then the closure checks. Pages and artifacts arrive through `BatchInputs` and the
//! retained native revision through `NativeSource`, so the file-backed driver and the
//! in-memory test admission run the same passes.
use super::{
    AdmittedBatch, BatchCounters, BatchLimits,
    admission_proof::AdmissionProof,
    descriptor::{
        ArtifactEntry, Descriptor, Disposition, ExtensionEntry, GenerationOrigin, ImportOrigin,
        PageEntry, PageKind, RowOrder, SourceManifestHasher, SourceRow, check_page_bytes,
        parse_page,
    },
    limits::STAGE_CHECK_COPIED_BYTES,
};
use crate::{
    index_coordinator::{CopiedInput, copy_semantic_input_to_stage, open_semantic_input},
    model::{CancelFlag, IndexPin},
    native_evidence as native,
    scip_admission::{PinnedProducer, admission, file_uri, order},
    scip_raw::{self, AuthenticatedArtifact, DocumentSource, ScipCaptureError},
    store::{
        InventoryStream, NativeReader, Store,
        staging::{
            Stage, StageBudget, StageClaimSink, artifact_file, extension_file, lookup_assigned,
        },
    },
};
use anyhow::{Context, Result};
use rusqlite::{Connection, OptionalExtension, params};
use serde::de::DeserializeOwned;
use std::{
    borrow::Cow,
    collections::BTreeMap,
    io::Read,
    path::{Path, PathBuf},
    sync::atomic::Ordering,
};

/// Who owns the stage: the claimed request and its claim incarnation.
#[derive(Debug, Clone, Copy)]
pub struct StageOwner<'a> {
    pub request_id: &'a str,
    pub incarnation: &'a str,
}

/// The retained captured revision: its inventory in stored order and its source bytes.
pub(crate) trait NativeSource {
    fn next_inventory(&mut self) -> Result<Option<native::Document>>;
    fn source_bytes(&mut self, document: &native::Document) -> Result<Vec<u8>>;
}

/// Page and artifact bytes named by the descriptor.
pub(crate) trait BatchInputs {
    /// One page's bytes, read whole. The length must equal the descriptor entry.
    fn page(&mut self, entry: &PageEntry) -> Result<Vec<u8>>;
    /// Copies one artifact to `dest`, reporting the running byte total.
    fn copy_artifact(
        &mut self,
        entry: &ArtifactEntry,
        dest: &Path,
        limits: &BatchLimits,
        progress: &mut dyn FnMut(u64) -> Result<()>,
    ) -> Result<CopiedInput>;
    /// Copies one artifact's expansion sidecar to `dest` (#1690 B2).
    fn copy_extension(
        &mut self,
        _entry: &ExtensionEntry,
        _dest: &Path,
        _limits: &BatchLimits,
    ) -> Result<CopiedInput> {
        Err(admission("extension input").into())
    }
}

/// Which artifact a decode reads and the capture it authenticates against: the batch's own
/// artifact, or a delta's base artifact, whose proofs keep the base's identity and capture C
/// and whose documents the delta does not inherit are skipped (#1416).
#[derive(Clone, Copy)]
pub(crate) struct ArtifactSide<'a> {
    /// The artifact's ordinal in the stage.
    pub ordinal: u32,
    pub entry: &'a ArtifactEntry,
    pub source_revision: &'a str,
    pub project_root: &'a str,
    pub skip_unassigned: bool,
}

impl<'a> ArtifactSide<'a> {
    /// One of the batch's own artifacts.
    pub fn own(entry: &'a ArtifactEntry, descriptor: &'a Descriptor) -> Self {
        Self {
            ordinal: entry.ordinal,
            entry,
            source_revision: &descriptor.source_revision,
            project_root: &descriptor.metadata.project_root,
            skip_unassigned: false,
        }
    }

    /// Base artifact `entry` of a delta whose base descriptor is `base`.
    pub fn base(entry: &'a ArtifactEntry, base: &'a Descriptor) -> Self {
        Self {
            ordinal: crate::store::staging::BASE_ARTIFACT_OFFSET + entry.ordinal,
            entry,
            source_revision: &base.source_revision,
            project_root: &base.metadata.project_root,
            skip_unassigned: true,
        }
    }
}

/// Everything a pass needs besides the stage and the sources of bytes.
pub(crate) struct Passes<'a> {
    pub descriptor: &'a Descriptor,
    pub producer: &'a PinnedProducer,
    pub limits: &'a BatchLimits,
    pub cancel: &'a CancelFlag,
    pub budget: StageBudget,
    /// Package roots from the captured revision's retained native config (#443).
    pub module_roots: &'a scip_raw::ModuleRoots,
    /// The captured revision's retained native config, the source of Cargo manifests (#394).
    pub native_config: &'a [serde_json::Value],
    /// What the batch's expansion sidecars may still read, the delta base's included (#1690).
    pub expansions: std::cell::Cell<crate::expansions::Budget>,
}

pub(crate) fn check_cancel(cancel: &CancelFlag) -> std::result::Result<(), ScipCaptureError> {
    if cancel.load(Ordering::Relaxed) {
        Err(ScipCaptureError::Cancelled)
    } else {
        Ok(())
    }
}

fn read_page<R: DeserializeOwned>(
    inputs: &mut dyn BatchInputs,
    entry: &PageEntry,
    counters: &mut BatchCounters,
) -> Result<super::descriptor::Page<R>> {
    let bytes = inputs.page(entry)?;
    counters.page_buffer_begin(bytes.len() as u64);
    let parsed = (|| {
        check_page_bytes(entry, &bytes)?;
        let page = parse_page::<R>(&bytes)?;
        page.check_entry(entry)?;
        Ok::<_, ScipCaptureError>(page)
    })();
    drop(bytes);
    counters.page_buffer_end();
    Ok(parsed?)
}

/// Every source a coverage row assigns to an artifact was decoded from it.
fn check_assigned_documents(conn: &Connection) -> Result<()> {
    let unseen: i64 = conn.query_row(
        "SELECT COUNT(*) FROM coverage c WHERE c.artifact IS NOT NULL \
         AND NOT EXISTS (SELECT 1 FROM documents d WHERE d.source_ord=c.source_ord)",
        [],
        |r| r.get(0),
    )?;
    if unseen != 0 {
        return Err(ScipCaptureError::InvalidArtifact("missing artifact document".into()).into());
    }
    Ok(())
}

/// The base disposition an inherited source keeps (#1416 rule 4): the staged base document at
/// the same key must have one, and its captured content hash and byte length must equal the
/// delta's. A base artifact is staged at `BASE_ARTIFACT_OFFSET` plus its base ordinal.
fn inherited_disposition(conn: &Connection, source: i64) -> Result<(Option<u32>, Option<String>)> {
    type Row = (
        Option<String>,
        Option<i64>,
        Option<i64>,
        Option<String>,
        String,
        i64,
    );
    let row: Option<Row> = conn
        .prepare_cached(
            "SELECT b.content_hash,b.byte_length,b.artifact,b.exclusion,s.content_hash,s.byte_length \
             FROM sources s JOIN base_documents b ON b.language=s.language AND b.path=s.path \
             WHERE s.ord=?1",
        )?
        .query_row([source], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?, row.get(5)?))
        })
        .optional()?;
    let Some((base_hash, base_length, artifact, exclusion, hash, length)) = row else {
        return Err(admission("delta base").into());
    };
    if base_hash.as_deref() != Some(hash.as_str()) || base_length != Some(length) {
        return Err(admission("delta base").into());
    }
    match (artifact, exclusion) {
        (Some(artifact), None) => {
            let artifact = u32::try_from(artifact).map_err(|_| admission("delta base"))?;
            Ok((
                Some(crate::store::staging::BASE_ARTIFACT_OFFSET + artifact),
                None,
            ))
        }
        (None, Some(exclusion)) => Ok((None, Some(exclusion))),
        _ => Err(admission("delta base").into()),
    }
}

fn key(language: &str, path: &str) -> (usize, Vec<u8>) {
    (order(language), path.as_bytes().to_vec())
}

/// Keeps staged-file I/O failures typed even though the SCIP decoder reports read failures
/// as invalid artifacts. Malformed bytes without an underlying I/O error keep that result.
#[cfg(test)]
fn with_artifact_reader<R: Read, T>(
    reader: R,
    decode: impl FnOnce(&mut dyn Read) -> std::result::Result<T, ScipCaptureError>,
) -> Result<T> {
    struct FaultReader<'a, R> {
        reader: R,
        fault: &'a mut Option<std::io::Error>,
    }
    impl<R: Read> Read for FaultReader<'_, R> {
        fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
            match self.reader.read(buffer) {
                Err(error) if error.kind() != std::io::ErrorKind::Interrupted => {
                    let kind = error.kind();
                    if self.fault.is_none() {
                        *self.fault = Some(error);
                    }
                    Err(std::io::Error::from(kind))
                }
                result => result,
            }
        }
    }
    let mut fault = None;
    let decoded = decode(&mut FaultReader {
        reader,
        fault: &mut fault,
    });
    if let Some(error) = fault {
        return Err(error.into());
    }
    Ok(decoded?)
}

/// A stored expansion of `trigger`, whose spans are `spans`.
fn expansion(
    origin: crate::expansions::Origin,
    trigger: &crate::expansions::Trigger,
    spans: &crate::expansions::TriggerSpans,
) -> crate::semantic_records::ProducerExpansion {
    use crate::expansions::{Origin, TriggerKind};
    use crate::semantic_records::{
        ExpansionOrigin, ExpansionTrigger, ExpansionTriggerKind, ProducerExpansion,
    };
    ProducerExpansion {
        origin: match origin {
            Origin::Source => ExpansionOrigin::Source,
            Origin::DefinitionBody => ExpansionOrigin::DefinitionBody,
            Origin::Generated => ExpansionOrigin::Generated,
        },
        trigger: ExpansionTrigger {
            kind: match trigger.kind {
                TriggerKind::FnLike => ExpansionTriggerKind::MacroInvocation,
                TriggerKind::Attr => ExpansionTriggerKind::Attribute,
                TriggerKind::Derive => ExpansionTriggerKind::Derive,
            },
            range: spans.range.clone(),
        },
    }
}

/// The packages whose declarations the checkout can hold: its Cargo packages, and any package
/// the artifact defines a symbol of. Names only: a version proves nothing here.
struct CheckoutPackages<'a> {
    cargo: &'a std::collections::BTreeSet<String>,
    defined: std::collections::BTreeSet<String>,
    /// Whether each symbol asked about can name a declaration here: many uses share a few.
    known: std::collections::HashMap<&'a str, bool>,
    /// The live bytes reserved for the two sets above.
    held: u64,
}

impl<'a> CheckoutPackages<'a> {
    fn new(
        conn: &Connection,
        artifact: u32,
        cargo_targets: &'a scip_raw::CargoTargets,
        budget: &mut crate::expansions::Budget,
        cancel: &CancelFlag,
    ) -> Result<Self> {
        let mut packages = Self {
            cargo: cargo_targets.packages(),
            defined: std::collections::BTreeSet::new(),
            known: std::collections::HashMap::new(),
            held: 0,
        };
        let mut statement = conn.prepare_cached(
            "SELECT DISTINCT symbol FROM claims WHERE artifact=?1 AND presence=?2 AND symbol IS NOT NULL",
        )?;
        let mut rows =
            statement.query(params![artifact, crate::store::staging::PRESENCE_DECLARED])?;
        while let Some(row) = rows.next()? {
            check_cancel(cancel)?;
            if let Some(name) = symbol_package(row.get_ref(0)?.as_str()?)
                && !packages.defined.contains(&name)
            {
                packages.reserve(name.len(), budget)?;
                packages.defined.insert(name);
            }
        }
        Ok(packages)
    }

    /// Reserves one entry of either set, `text` bytes long, before it is kept.
    fn reserve(
        &mut self,
        text: usize,
        budget: &mut crate::expansions::Budget,
    ) -> std::result::Result<(), ScipCaptureError> {
        // An entry is at most a `String`; a set or map can hold twice its entries' room.
        let bytes = (2 * std::mem::size_of::<(String, bool)>() + text) as u64;
        budget
            .reserve(bytes)
            .map_err(|_| ScipCaptureError::LimitExceeded("extension memory".into()))?;
        self.held += bytes;
        Ok(())
    }

    /// Whether `symbol` may name a declaration of the checkout. One whose package cannot be
    /// read may.
    fn holds(
        &mut self,
        symbol: &'a str,
        budget: &mut crate::expansions::Budget,
    ) -> std::result::Result<bool, ScipCaptureError> {
        if let Some(known) = self.known.get(symbol) {
            return Ok(*known);
        }
        let holds = symbol_package(symbol)
            .is_none_or(|name| self.cargo.contains(&name) || self.defined.contains(&name));
        self.reserve(0, budget)?;
        self.known.insert(symbol, holds);
        Ok(holds)
    }
}

/// The package name a SCIP symbol states, when it can be read.
fn symbol_package(symbol: &str) -> Option<String> {
    let name = scip::symbol::parse_symbol(symbol)
        .ok()?
        .package
        .into_option()?
        .name;
    (!name.is_empty()).then_some(name)
}

/// Whether each of `spans`, one document's triggers in their validated order (by start, then
/// end), is inside another. `inspect` runs once per trigger.
fn nested_triggers(
    spans: &[crate::expansions::TriggerSpans],
    mut inspect: impl FnMut() -> std::result::Result<(), ScipCaptureError>,
) -> std::result::Result<Vec<bool>, ScipCaptureError> {
    let mut nested = Vec::with_capacity(spans.len());
    // The greatest end so far: an earlier trigger that ends no sooner holds this one, as does
    // the next one when it starts where this one does.
    let mut reached = None;
    for (at, trigger) in spans.iter().enumerate() {
        inspect()?;
        let range = &trigger.range;
        let next = spans.get(at + 1);
        nested.push(
            reached.is_some_and(|end| range.end <= end)
                || next.is_some_and(|next| next.range.start == range.start),
        );
        reached = reached.max(Some(range.end));
    }
    Ok(nested)
}

/// The generated uses of one document to stage (#1690 C3), one at a time: each record whose
/// symbol may name a declaration of the checkout, then one fact without a symbol for each
/// trigger that leaves a use unaccounted, because a name in it resolved to nothing in the
/// source or because it is inside another trigger.
fn generated_uses<'a, 's: 'a>(
    entry: &'s crate::expansions::Entry,
    spans: &'a [crate::expansions::TriggerSpans],
    packages: &'a mut CheckoutPackages<'s>,
    budget: &mut crate::expansions::Budget,
    cancel: &CancelFlag,
) -> std::result::Result<
    impl Iterator<Item = crate::semantic_records::GeneratedUse> + use<'a, 's>,
    ScipCaptureError,
> {
    use crate::expansions::Origin;
    let fact = move |at: usize, symbol: Option<String>, call: bool, origin: Origin| {
        crate::semantic_records::GeneratedUse {
            symbol,
            call,
            expansion: expansion(origin, &entry.triggers[at], &spans[at]),
            annotated: spans[at].annotated.clone(),
        }
    };
    let nested = nested_triggers(spans, || check_cancel(cancel))?;
    let mut unlocated: Vec<bool> = entry
        .triggers
        .iter()
        .map(|trigger| trigger.unresolved_local != 0)
        .collect();
    for record in &entry.generated {
        check_cancel(cancel)?;
        let at = record.trigger as usize;
        if packages.holds(&record.symbol, budget)? && nested[at] {
            unlocated[at] = true;
        }
    }
    let known = &packages.known;
    let located = entry
        .generated
        .iter()
        .filter(move |record| !nested[record.trigger as usize] && known[record.symbol.as_str()])
        .map(move |record| {
            fact(
                record.trigger as usize,
                Some(record.symbol.clone()),
                record.call,
                record.origin,
            )
        });
    let unlocated = unlocated
        .into_iter()
        .enumerate()
        .filter(|(_, unlocated)| *unlocated)
        .map(move |(at, _)| fact(at, None, false, Origin::Generated));
    Ok(located.chain(unlocated))
}

impl Passes<'_> {
    /// Stores the descriptor and its artifact entries before any page is read.
    pub fn begin(&self, conn: &Connection, descriptor_bytes: &[u8], sha256: &str) -> Result<()> {
        conn.execute(
            "INSERT INTO header(singleton, descriptor_sha256, descriptor_bytes) VALUES(1,?1,?2)",
            params![sha256, descriptor_bytes],
        )?;
        for artifact in &self.descriptor.artifacts {
            conn.execute(
                "INSERT INTO artifacts(ordinal, path, languages, sha256, byte_length, expansions_sha256, expansions_length) VALUES(?1,?2,?3,?4,?5,?6,?7)",
                params![
                    artifact.ordinal,
                    artifact.relative_path,
                    artifact.languages_json(),
                    artifact.sha256,
                    artifact.byte_length as i64,
                    self.descriptor
                        .extension(artifact.ordinal)
                        .map(|extension| extension.sha256.clone()),
                    self.descriptor
                        .extension(artifact.ordinal)
                        .map(|extension| extension.byte_length as i64),
                ],
            )?;
        }
        Ok(())
    }

    /// Source pages: strictly ordered rows, merged one-to-one against the streamed retained
    /// inventory, hashed against the descriptor and staged. Returns the Cargo target of each
    /// Rust document, read from the retained manifests and every authenticated Rust source
    /// (owner ruling 2026-10-30, #394).
    pub fn source_pass(
        &self,
        conn: &Connection,
        inputs: &mut dyn BatchInputs,
        native: &mut dyn NativeSource,
        counters: &mut BatchCounters,
    ) -> Result<scip_raw::CargoTargets> {
        let descriptor = self.descriptor;
        let mut cargo = scip_raw::CargoTargetsBuilder::from_native_config(self.native_config);
        // Documents whose `cfg_if!` branches the Cargo targets read again (#1614).
        let mut cargo_sources = BTreeMap::new();
        let mut rows_order = RowOrder::source();
        let mut hasher = SourceManifestHasher::new(&descriptor.source_set.id);
        let mut ord = 0i64;
        for entry in descriptor
            .pages
            .iter()
            .filter(|entry| entry.kind == PageKind::Source)
        {
            check_cancel(self.cancel)?;
            let page = read_page::<SourceRow>(inputs, entry, counters)?;
            conn.execute_batch(crate::store::staging::UNIT_BEGIN)?;
            for row in &page.rows {
                row.check(&descriptor.source_set.languages)?;
                rows_order.push(&row.language, &row.relative_path)?;
            }
            for row in &page.rows {
                if ord as u64 >= self.limits.source_documents {
                    return Err(ScipCaptureError::LimitExceeded("source documents".into()).into());
                }
                let Some(retained) = native.next_inventory()? else {
                    return Err(admission("extra captured source").into());
                };
                let mismatch = match key(&row.language, &row.relative_path)
                    .cmp(&key(&retained.key.language, &retained.key.path))
                {
                    std::cmp::Ordering::Less => Some("extra captured source"),
                    std::cmp::Ordering::Greater => Some("missing captured source"),
                    std::cmp::Ordering::Equal => (retained.content_hash != row.content_hash
                        || retained.byte_length as u64 != row.byte_length
                        || retained.key.source_set_id != descriptor.source_set.id
                        || retained.revision_id != descriptor.source_revision)
                        .then_some("captured source mismatch"),
                };
                if let Some(detail) = mismatch {
                    return Err(admission(detail).into());
                }
                self.stage_source(
                    conn,
                    native,
                    &retained,
                    ord,
                    &mut cargo,
                    &mut cargo_sources,
                    &mut hasher,
                )?;
                ord += 1;
            }
            conn.execute_batch(crate::store::staging::UNIT_COMMIT)?;
            self.budget.check()?;
        }
        if native.next_inventory()?.is_some() {
            return Err(admission("missing captured source").into());
        }
        if hasher.finish() != descriptor.source_manifest_hash {
            return Err(admission("source manifest hash").into());
        }
        cargo.finish(&mut |path| cargo_source(native, &cargo_sources, path))
    }

    /// Authenticates and stages one captured inventory entry for either admission source.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn stage_source(
        &self,
        conn: &Connection,
        native: &mut dyn NativeSource,
        document: &native::Document,
        ord: i64,
        cargo: &mut scip_raw::CargoTargetsBuilder,
        cargo_sources: &mut BTreeMap<String, native::Document>,
        hasher: &mut SourceManifestHasher,
    ) -> Result<()> {
        let bytes = native.source_bytes(document)?;
        if bytes.len() != document.byte_length || scip_raw::sha(&bytes) != document.content_hash {
            return Err(admission("captured source hash").into());
        }
        if !cargo.is_empty()
            && self.producer.languages.iter().any(|l| l == "rust")
            && document.key.language == "rust"
        {
            // A queued `cfg_if!` is read later from these bytes, read again (#1614).
            if cargo.add_document(&document.key.path, &bytes) {
                cargo_sources.insert(document.key.path.clone(), document.clone());
            }
        }
        hasher.push(
            &document.key.language,
            &document.key.path,
            &document.content_hash,
        );
        conn.prepare_cached(
            "INSERT INTO sources(ord, language, path, content_hash, byte_length) VALUES(?1,?2,?3,?4,?5)",
        )?
        .execute(params![
            ord,
            document.key.language,
            document.key.path,
            document.content_hash,
            document.byte_length as i64
        ])?;
        Ok(())
    }

    /// Coverage pages: strictly ordered rows, each bound to a staged source and either an
    /// artifact of its language, a closed exclusion reason, or, in a delta, its base
    /// disposition (#1416). An inherited document must have a base disposition and the same
    /// content hash and byte length at the delta's capture as at the base's (rule 4); it is
    /// staged with that disposition, its base artifact at `BASE_ARTIFACT_OFFSET + k`.
    pub fn coverage_pass(
        &self,
        conn: &Connection,
        inputs: &mut dyn BatchInputs,
        counters: &mut BatchCounters,
    ) -> Result<()> {
        let descriptor = self.descriptor;
        let mut rows_order = RowOrder::coverage();
        let (mut covered, mut excluded, mut inherited) = (0u64, 0u64, 0u64);
        for entry in descriptor
            .pages
            .iter()
            .filter(|entry| entry.kind == PageKind::Coverage)
        {
            check_cancel(self.cancel)?;
            let page = read_page::<super::descriptor::CoverageRow>(inputs, entry, counters)?;
            conn.execute_batch(crate::store::staging::UNIT_BEGIN)?;
            for row in &page.rows {
                rows_order.push(&row.language, &row.relative_path)?;
                let disposition = row.disposition()?;
                let source: Option<i64> = {
                    let mut statement = conn
                        .prepare_cached("SELECT ord FROM sources WHERE language=?1 AND path=?2")?;
                    let mut rows = statement.query(params![row.language, row.relative_path])?;
                    rows.next()?.map(|r| r.get(0)).transpose()?
                };
                let Some(source) = source else {
                    return Err(admission("unbound coverage path").into());
                };
                if !self.producer.languages.contains(&row.language) {
                    return Err(admission("unbound coverage path").into());
                }
                let (artifact, exclusion, from_base) = match disposition {
                    Disposition::Covered { artifact } => {
                        let bound = descriptor
                            .artifacts
                            .get(artifact as usize)
                            .is_some_and(|entry| entry.languages.contains(&row.language));
                        if !bound {
                            return Err(admission("coverage artifact").into());
                        }
                        covered += 1;
                        (Some(artifact), None, false)
                    }
                    Disposition::Excluded(reason) => {
                        excluded += 1;
                        (None, Some(reason.as_str().to_owned()), false)
                    }
                    Disposition::Inherited => {
                        if descriptor.delta.is_none() {
                            return Err(admission("delta base").into());
                        }
                        let (artifact, exclusion) = inherited_disposition(conn, source)?;
                        inherited += 1;
                        (artifact, exclusion, true)
                    }
                };
                conn.prepare_cached(
                    "INSERT INTO coverage(source_ord, artifact, exclusion, inherited) VALUES(?1,?2,?3,?4)",
                )?
                .execute(params![source, artifact, exclusion, from_base])?;
            }
            conn.execute_batch(crate::store::staging::UNIT_COMMIT)?;
            self.budget.check()?;
        }
        let mut requested = 0u64;
        for language in &self.producer.languages {
            let count: i64 = conn.query_row(
                "SELECT COUNT(*) FROM sources WHERE language=?1",
                [language],
                |r| r.get(0),
            )?;
            requested += count as u64;
        }
        if covered + excluded + inherited != requested {
            return Err(admission("coverage completion").into());
        }
        if covered != descriptor.totals.covered_documents
            || excluded != descriptor.totals.excluded_documents
            || inherited != descriptor.totals.inherited_documents
        {
            return Err(admission("page totals").into());
        }
        Ok(())
    }

    /// Copies each artifact into the stage, authenticates the copy against the descriptor,
    /// then decodes the staged copy into `claims`.
    pub fn artifact_pass(
        &self,
        stage_dir: &Path,
        conn: &Connection,
        inputs: &mut dyn BatchInputs,
        native: &mut dyn NativeSource,
        cargo_targets: &scip_raw::CargoTargets,
        counters: &mut BatchCounters,
    ) -> Result<()> {
        let descriptor = self.descriptor;
        for entry in &descriptor.artifacts {
            check_cancel(self.cancel)?;
            let dest = artifact_file(stage_dir, entry.ordinal);
            let mut last_check = 0u64;
            let copied = inputs.copy_artifact(entry, &dest, self.limits, &mut |total| {
                check_cancel(self.cancel)?;
                if total - last_check >= STAGE_CHECK_COPIED_BYTES {
                    last_check = total;
                    self.budget.check()?;
                }
                Ok(())
            })?;
            self.budget.check()?;
            if copied.len != entry.byte_length {
                return Err(admission("artifact length").into());
            }
            if copied.sha256 != entry.sha256 {
                return Err(admission("artifact digest").into());
            }
            self.decode(
                ArtifactSide::own(entry, descriptor),
                &dest,
                conn,
                native,
                cargo_targets,
                counters,
            )?;
            // The authoritative check of its paired sidecar, on the authenticated copy (#1690
            // B2, point 2): a failure is a typed import failure, with no fallback.
            if let Some(extension) = descriptor.extension(entry.ordinal) {
                let staged = extension_file(stage_dir, entry.ordinal);
                let copied = inputs.copy_extension(extension, &staged, self.limits)?;
                if copied.len != extension.byte_length || copied.sha256 != extension.sha256 {
                    return Err(admission("extension digest").into());
                }
                let sidecar = std::fs::read(&staged).context("staged extension")?;
                self.check_extension(
                    ArtifactSide::own(entry, descriptor),
                    &dest,
                    &sidecar,
                    conn,
                    native,
                    cargo_targets,
                )?;
            }
            #[cfg(all(feature = "test-support", unix))]
            if entry.ordinal == 0 {
                pause_after_first_artifact()?;
            }
        }
        if self.descriptor.delta.is_none() {
            check_assigned_documents(conn)?;
        }
        Ok(())
    }

    /// Validate `sidecar`, the expansion sidecar Trellis paired with the staged artifact at
    /// `staged` (#1690 B2), against the captured texts of the documents assigned to it, charged
    /// to the batch's extension budget. A delta base's sidecar is checked only for the
    /// documents the delta inherits from it. Its uses are then staged as `useExtension`
    /// and `generatedUse` claims.
    pub(crate) fn check_extension(
        &self,
        side: ArtifactSide<'_>,
        staged: &Path,
        sidecar: &[u8],
        conn: &Connection,
        native: &mut dyn NativeSource,
        cargo_targets: &scip_raw::CargoTargets,
    ) -> Result<()> {
        check_cancel(self.cancel)?;
        let scip = std::fs::read(staged).context("staged artifact")?;
        let mut documents = StagedTexts {
            conn,
            side,
            native,
            source_set_id: &self.descriptor.source_set.id,
            revision_id: &self.descriptor.source_revision,
            encoding: self.descriptor.producer.position_encoding,
        };
        let mut budget = self.expansions.get();
        let result = crate::expansions::validate(
            &scip,
            sidecar,
            crate::expansions::Writer::Trellis,
            &mut documents,
            &mut budget,
        );
        match result {
            Ok(parsed) => {
                self.stage_uses(
                    side,
                    &scip,
                    &crate::scip_raw::sha(sidecar),
                    parsed,
                    conn,
                    &mut documents,
                    cargo_targets,
                    &mut budget,
                )?;
                // The decoded sidecar is dropped here: its live memory is returned, while its
                // bytes and records stay charged to the batch.
                budget.release(crate::expansions::charge_of(sidecar));
                self.expansions.set(budget);
                Ok(())
            }
            Err(crate::expansions::Failure::Invalid(detail)) => {
                Err(ScipCaptureError::InvalidArtifact(format!("expansions: {detail}")).into())
            }
            Err(crate::expansions::Failure::Limit(limit)) => {
                Err(ScipCaptureError::LimitExceeded(limit.into()).into())
            }
            Err(crate::expansions::Failure::Fault(error)) => Err(error),
        }
    }

    /// Stage each use of a validated sidecar as a `useExtension` claim of its document
    /// (#1690 C1). A use whose occurrence admitted no claim, as in a capped document, is left
    /// out. Uses of identical occurrences share one claim: a call before a reference, then the
    /// smallest fact digest. An uncapped document's generated uses are staged beside them.
    #[allow(clippy::too_many_arguments)]
    fn stage_uses(
        &self,
        side: ArtifactSide<'_>,
        scip: &[u8],
        sha256: &str,
        sidecar: crate::expansions::Sidecar,
        conn: &Connection,
        documents: &mut StagedTexts<'_, '_, '_>,
        cargo_targets: &scip_raw::CargoTargets,
        budget: &mut crate::expansions::Budget,
    ) -> Result<()> {
        use crate::expansions::Documents as _;
        let artifact = self.artifact_context(side, cargo_targets, 0);
        let binding = scip_raw::ExtensionBinding {
            sha256,
            artifact_ordinal: side.entry.ordinal,
        };
        let wires = crate::expansions::artifact_documents(scip)?;
        let mut sink = StageClaimSink::new(conn, &self.budget, side.ordinal);
        // Read once, at the first document that has a generated use to check.
        let mut packages: Option<CheckoutPackages> = None;
        for ((path, wire), entry) in wires.iter().zip(&sidecar.documents) {
            let generates = !entry.generated.is_empty()
                || entry
                    .triggers
                    .iter()
                    .any(|trigger| trigger.unresolved_local != 0);
            if entry.uses.is_empty() && !generates {
                continue;
            }
            let Some(assigned) = documents.assigned(path)? else {
                continue;
            };
            check_cancel(self.cancel)?;
            let generates = generates
                && conn
                    .prepare_cached("SELECT capped<>0 FROM documents WHERE source_ord=?1")?
                    .query_row([assigned.ord], |row| row.get(0))
                    .optional()?
                    == Some(false);
            if entry.uses.is_empty() && !generates {
                continue;
            }
            let text = documents.text(path)?;
            let spans = crate::expansions::trigger_spans(entry, &text, documents.encoding)
                .map_err(|failure| ScipCaptureError::InvalidArtifact(failure.to_string()))?;
            // Only a use names an occurrence; a generated use needs none decoded.
            let document = if entry.uses.is_empty() {
                scip_raw::document_header(wire)?
            } else {
                scip_raw::parse_document(wire).map_err(|_| admission("paired document"))?
            };
            let mut chosen = BTreeMap::new();
            for annotation in &entry.uses {
                let trigger = annotation.trigger as usize;
                let (claim, occurrence) = scip_raw::use_extension_claim(
                    &artifact,
                    &document,
                    &assigned.language,
                    &document.occurrences[annotation.occurrence as usize],
                    annotation.call,
                    expansion(annotation.origin, &entry.triggers[trigger], &spans[trigger]),
                    binding,
                )?;
                let admitted: bool = conn
                    .prepare_cached(
                        "SELECT EXISTS(SELECT 1 FROM claims WHERE artifact=?1 AND fact_digest=?2)",
                    )?
                    .query_row(params![side.ordinal, occurrence], |row| row.get(0))?;
                if !admitted {
                    continue;
                }
                let rank = (!annotation.call, claim.fact_digest.clone());
                match chosen.entry(occurrence) {
                    std::collections::btree_map::Entry::Vacant(entry) => {
                        entry.insert((rank, claim));
                    }
                    std::collections::btree_map::Entry::Occupied(mut entry) => {
                        if rank < entry.get().0 {
                            entry.insert((rank, claim));
                        }
                    }
                }
            }
            sink.stage_extensions(
                assigned.ord,
                chosen.into_values().map(|(_, claim)| Ok(claim)),
            )?;
            if !generates {
                continue;
            }
            if packages.is_none() {
                packages = Some(CheckoutPackages::new(
                    conn,
                    side.ordinal,
                    cargo_targets,
                    budget,
                    self.cancel,
                )?);
            }
            let packages = packages.as_mut().expect("just read");
            let facts = generated_uses(entry, &spans, packages, budget, self.cancel)?;
            let claims = facts.map(|fact| {
                check_cancel(self.cancel)?;
                let language = &assigned.language;
                scip_raw::generated_use_claim(&artifact, &document, language, &fact, binding)
            });
            sink.stage_extensions(assigned.ord, claims)?;
        }
        budget.release(crate::expansions::Budget {
            memory: packages.map_or(0, |packages| packages.held),
            ..Default::default()
        });
        Ok(())
    }

    pub(crate) fn decode(
        &self,
        side: ArtifactSide<'_>,
        staged: &Path,
        conn: &Connection,
        native: &mut dyn NativeSource,
        cargo_targets: &scip_raw::CargoTargets,
        counters: &mut BatchCounters,
    ) -> Result<()> {
        let mut decoder = scip_raw::ScipDecodeContinuation::new(
            std::fs::File::open(staged).context("staged artifact")?,
            side.entry.byte_length,
            self.limits,
        )?;
        let assigned: i64 = conn.query_row(
            "SELECT COUNT(*) FROM coverage WHERE artifact=?1",
            [side.ordinal],
            |row| row.get(0),
        )?;
        let assigned =
            u64::try_from(assigned).map_err(|_| admission("invalid assigned document count"))?;
        while !self.decode_advance(
            side,
            &mut decoder,
            conn,
            native,
            cargo_targets,
            counters,
            assigned,
        )? {}
        Ok(())
    }

    /// The authenticated identity one artifact side decodes under.
    fn artifact_context<'c>(
        &'c self,
        side: ArtifactSide<'c>,
        cargo_targets: &'c scip_raw::CargoTargets,
        assigned_documents: u64,
    ) -> AuthenticatedArtifact<'c> {
        let descriptor = self.descriptor;
        AuthenticatedArtifact {
            artifact_hash: &side.entry.sha256,
            producer_id: &self.producer.name,
            producer_version: &self.producer.version,
            source_set_id: &descriptor.source_set.id,
            source_revision: side.source_revision,
            position_encoding: self.producer.position_encoding,
            protocol_version: descriptor.metadata.protocol_version,
            text_document_encoding: descriptor.metadata.text_document_encoding,
            project_root_uri: side.project_root,
            module_roots: self.module_roots,
            cargo_targets,
            assigned_documents,
        }
    }

    /// Reads a delta's base artifact that no inherited document is assigned to, only for the
    /// presence symbols of the documents it skips, all of them (#1656). It stages no row of
    /// its own; a capped document's symbols are unknown.
    pub(crate) fn scan_skipped(
        &self,
        side: ArtifactSide<'_>,
        bytes: &[u8],
        conn: &Connection,
        cargo_targets: &scip_raw::CargoTargets,
        counters: &mut BatchCounters,
    ) -> Result<()> {
        let mut decoder = scip_raw::ScipDecodeContinuation::new(
            std::io::Cursor::new(bytes),
            side.entry.byte_length,
            self.limits,
        )?;
        let context = self.artifact_context(side, cargo_targets, 0);
        let mut sink = StageClaimSink::new(conn, &self.budget, side.ordinal);
        let mut skip =
            |_: &str, _: &str| -> std::result::Result<DocumentSource<'static>, ScipCaptureError> {
                Err(ScipCaptureError::Skip)
            };
        loop {
            match decoder.advance(
                &context,
                &mut skip,
                counters,
                self.limits,
                &mut sink,
                self.cancel,
            ) {
                Ok(Some(_)) => return Ok(()),
                Ok(None) => {}
                Err(error) => {
                    return Err(sink
                        .take_fault()
                        .or_else(|| decoder.take_read_fault().map(Into::into))
                        .unwrap_or_else(|| error.into()));
                }
            }
        }
    }

    /// Decode one original top-level wire unit and commit only that unit to the private stage.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn decode_advance(
        &self,
        side: ArtifactSide<'_>,
        decoder: &mut scip_raw::ScipDecodeContinuation<std::fs::File>,
        conn: &Connection,
        native: &mut dyn NativeSource,
        cargo_targets: &scip_raw::CargoTargets,
        counters: &mut BatchCounters,
        assigned_documents: u64,
    ) -> Result<bool> {
        let descriptor = self.descriptor;
        let context = self.artifact_context(side, cargo_targets, assigned_documents);
        let mut sink = StageClaimSink::new(conn, &self.budget, side.ordinal);
        let mut fault: Option<anyhow::Error> = None;
        let mut resolve = |path: &str, language: &str| {
            let found = lookup_assigned(conn, side.ordinal, path);
            let assigned = match found {
                Ok(Some(assigned)) => assigned,
                Ok(None) if side.skip_unassigned => return Err(ScipCaptureError::Skip),
                Ok(None) => {
                    return Err(ScipCaptureError::InvalidArtifact(
                        "unlisted document".into(),
                    ));
                }
                Err(crate::store::staging::StageLookupError::Ambiguous) => {
                    return Err(ScipCaptureError::InvalidArtifact(
                        "ambiguous document path".into(),
                    ));
                }
                Err(error) => {
                    fault = Some(anyhow::Error::new(error).context("stage read"));
                    return Err(ScipCaptureError::InvalidArtifact("stage storage".into()));
                }
            };
            let language = crate::scip_raw::bind_document_language(
                language,
                &assigned.language,
                &self.producer.languages,
            )?;
            let document = native::Document {
                key: native::DocumentKey {
                    source_set_id: descriptor.source_set.id.clone(),
                    language: assigned.language.clone(),
                    path: path.to_owned(),
                },
                revision_id: descriptor.source_revision.clone(),
                content_hash: assigned.content_hash.clone(),
                byte_length: assigned.byte_length,
            };
            match native.source_bytes(&document) {
                Ok(bytes) => Ok(DocumentSource {
                    language: language.to_owned(),
                    bytes: Cow::Owned(bytes),
                    content_hash: assigned.content_hash,
                }),
                Err(error) => {
                    fault = Some(error);
                    Err(ScipCaptureError::InvalidArtifact("source read".into()))
                }
            }
        };
        let previous: (i64, i64) = conn.query_row(
            "SELECT documents,claims FROM artifacts WHERE ordinal=?1",
            [side.ordinal],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        let decoded = decoder.advance(
            &context,
            &mut resolve,
            counters,
            self.limits,
            &mut sink,
            self.cancel,
        );
        let complete = match decoded {
            Ok(summary) => summary.is_some(),
            Err(error) => {
                return Err(sink
                    .take_fault()
                    .or(fault)
                    .or_else(|| decoder.take_read_fault().map(Into::into))
                    .unwrap_or_else(|| error.into()));
            }
        };
        let totals = sink.finish()?;
        conn.execute(
            "UPDATE artifacts SET documents=?2,claims=?3 WHERE ordinal=?1",
            params![
                side.ordinal,
                previous.0 + totals.documents as i64,
                previous.1 + totals.claims as i64
            ],
        )?;
        self.budget.check()?;
        Ok(complete)
    }
}

/// Test hook: once artifact 0 is staged, binds `TRELLIS_TEST_SEMANTIC_STAGING_SOCKET`, signals
/// `.ready` and blocks until the test connects. A `.done` marker skips the pause, so a
/// recovering run proceeds.
#[cfg(all(feature = "test-support", unix))]
fn pause_after_first_artifact() -> Result<()> {
    use std::os::unix::net::UnixListener;
    let Some(path) = std::env::var_os("TRELLIS_TEST_SEMANTIC_STAGING_SOCKET") else {
        return Ok(());
    };
    let path = std::path::PathBuf::from(path);
    if !path.with_extension("done").exists() {
        let listener = UnixListener::bind(&path)?;
        std::fs::write(path.with_extension("ready"), [])?;
        let (_stream, _) = listener.accept()?;
    }
    Ok(())
}

/// File-backed pages and artifacts, opened with the no-follow rules under the workspace root.
pub(crate) struct FileInputs<'a> {
    pub root: &'a Path,
}

impl BatchInputs for FileInputs<'_> {
    fn page(&mut self, entry: &PageEntry) -> Result<Vec<u8>> {
        let (file, len) = open_semantic_input(self.root, &self.root.join(&entry.relative_path))?;
        if len != entry.byte_length {
            return Err(admission("page length").into());
        }
        let mut bytes = Vec::with_capacity(len as usize);
        file.take(len + 1).read_to_end(&mut bytes)?;
        Ok(bytes)
    }

    fn copy_artifact(
        &mut self,
        entry: &ArtifactEntry,
        dest: &Path,
        limits: &BatchLimits,
        progress: &mut dyn FnMut(u64) -> Result<()>,
    ) -> Result<CopiedInput> {
        copy_semantic_input_to_stage(
            self.root,
            &self.root.join(&entry.relative_path),
            dest,
            limits.artifact_bytes,
            progress,
        )
    }

    fn copy_extension(
        &mut self,
        entry: &ExtensionEntry,
        dest: &Path,
        limits: &BatchLimits,
    ) -> Result<CopiedInput> {
        copy_semantic_input_to_stage(
            self.root,
            &self.root.join(&entry.relative_path),
            dest,
            limits.extension_bytes,
            |_| Ok(()),
        )
    }
}

/// A retained revision read through the store's native reader.
pub(crate) struct ReaderSource<'r, 'a> {
    pub reader: &'r NativeReader<'a>,
    pub stream: Option<InventoryStream<'r>>,
}

impl NativeSource for ReaderSource<'_, '_> {
    fn next_inventory(&mut self) -> Result<Option<native::Document>> {
        match self.stream.as_mut() {
            Some(stream) => stream.next_document(),
            None => Ok(None),
        }
    }

    fn source_bytes(&mut self, document: &native::Document) -> Result<Vec<u8>> {
        self.reader.source_bytes(document)
    }
}

/// The captured texts of the documents assigned to one staged artifact, as the expansion
/// validator reads them (#1690 B2).
struct StagedTexts<'c, 's, 'n> {
    conn: &'c Connection,
    side: ArtifactSide<'s>,
    native: &'n mut dyn NativeSource,
    source_set_id: &'s str,
    revision_id: &'s str,
    encoding: u8,
}

impl StagedTexts<'_, '_, '_> {
    fn assigned(&self, path: &str) -> Result<Option<crate::store::staging::Assigned>> {
        lookup_assigned(self.conn, self.side.ordinal, path)
            .map_err(|_| anyhow::Error::from(admission("ambiguous document path")))
    }
}

impl crate::expansions::Documents for StagedTexts<'_, '_, '_> {
    fn hash(&mut self, path: &str) -> Result<Option<String>> {
        Ok(self.assigned(path)?.map(|assigned| assigned.content_hash))
    }

    fn text(&mut self, path: &str) -> Result<Vec<u8>> {
        let assigned = self
            .assigned(path)?
            .ok_or_else(|| admission("unlisted document"))?;
        let document = native::Document {
            key: native::DocumentKey {
                source_set_id: self.source_set_id.to_owned(),
                language: assigned.language,
                path: path.to_owned(),
            },
            revision_id: self.revision_id.to_owned(),
            content_hash: assigned.content_hash,
            byte_length: assigned.byte_length,
        };
        let bytes = self.native.source_bytes(&document)?;
        if bytes.len() != document.byte_length {
            return Err(admission("captured source length").into());
        }
        Ok(bytes)
    }

    fn position_encoding(&self) -> u8 {
        self.encoding
    }

    fn wanted(&mut self, path: &str) -> Result<bool> {
        // A delta base's entry describes the base's text: only an inherited document's is
        // checked, under the base identity (#1690 B3).
        Ok(!self.side.skip_unassigned || self.assigned(path)?.is_some())
    }
}

/// Reads again a document whose `cfg_if!` branches the Cargo targets queued (#1614), once per
/// document, so the queue keeps no source bytes. `NativeSource::source_bytes` is the
/// authenticated read: the retained reader hashes the stored blob against its stored hash and
/// checks that hash and the length against the document, so a changed source fails instead of
/// being read. Only the length is checked again here, without a second hash.
pub(crate) fn cargo_source(
    native: &mut dyn NativeSource,
    queued: &BTreeMap<String, native::Document>,
    path: &str,
) -> Result<Vec<u8>> {
    let document = queued
        .get(path)
        .ok_or_else(|| admission("captured source not queued"))?;
    let bytes = native.source_bytes(document)?;
    if bytes.len() != document.byte_length {
        return Err(admission("captured source length").into());
    }
    Ok(bytes)
}

/// Where a batch is read from and which project-root spellings its header may bind to.
#[derive(Debug, Clone)]
pub struct StageInput {
    /// The directory the descriptor, pages and artifacts are read under.
    pub input_root: PathBuf,
    pub project_roots: Vec<String>,
    pub origin: ImportOrigin,
    pub generation_id: Option<String>,
}

impl StageInput {
    /// An external import: the workspace is the input root and `file://<workspace>` the only
    /// project root.
    pub fn external(workspace: &Path) -> std::result::Result<Self, ScipCaptureError> {
        Ok(Self {
            input_root: workspace.to_owned(),
            project_roots: vec![file_uri(workspace)?],
            origin: ImportOrigin::External,
            generation_id: None,
        })
    }

    /// A Trellis-written batch read from its private generation directory. A pickup binds to
    /// the workspace; a run binds to its controlled worktree under the run directory, or to
    /// the workspace for a run in the checkout (#1528). The first spelling is the default.
    pub fn generated(
        workspace: &Path,
        origin: GenerationOrigin,
        generation_id: &str,
        generation_dir: &Path,
    ) -> std::result::Result<Self, ScipCaptureError> {
        let workspace = file_uri(workspace)?;
        let roots = match origin {
            GenerationOrigin::OwnerPickup => vec![workspace],
            GenerationOrigin::TrellisRun => {
                vec![format!("{}/worktree", file_uri(generation_dir)?), workspace]
            }
        };
        Ok(Self {
            input_root: generation_dir.to_owned(),
            project_roots: roots
                .into_iter()
                .flat_map(|bare| {
                    let slash = format!("{bare}/");
                    [bare, slash]
                })
                .collect(),
            origin: origin.into(),
            generation_id: Some(generation_id.to_owned()),
        })
    }
}

/// Reads the descriptor at `path` and checks it against its hash, `input`'s origin and the
/// pinned producers. Nothing else of the batch is read.
pub(crate) fn read_descriptor(
    input: &StageInput,
    path: &Path,
    sha256: &str,
    limits: &BatchLimits,
) -> Result<(Descriptor, PinnedProducer, Vec<u8>)> {
    let (file, len) = open_semantic_input(&input.input_root, path)?;
    if len > limits.descriptor_bytes {
        return Err(ScipCaptureError::LimitExceeded("descriptor bytes".into()).into());
    }
    let mut bytes = Vec::with_capacity(len as usize);
    file.take(len + 1).read_to_end(&mut bytes)?;
    let descriptor = Descriptor::parse_admitted(&bytes, sha256, limits)?;
    descriptor.check_origin(input.origin, input.generation_id.as_deref())?;
    let producer = descriptor.check_producer()?;
    Ok((descriptor, producer, bytes))
}

/// Admits the batch named by `descriptor_path` into a new stage. The descriptor and every
/// page and artifact are read under the input root; the captured revision is read from the
/// store.
#[allow(clippy::too_many_arguments)]
pub fn stage_batch(
    store: &Store,
    input: &StageInput,
    owner: StageOwner<'_>,
    descriptor_path: &Path,
    descriptor_sha256: &str,
    limits: &BatchLimits,
    counters: &mut BatchCounters,
    cancel: &CancelFlag,
) -> Result<AdmittedBatch> {
    #[cfg(feature = "test-support")]
    super::testing::reset_whole_snapshot_reads();
    let mut timer = crate::diagnostic_markers::PhaseTimer::new("stage");
    check_cancel(cancel)?;
    let root = input.input_root.as_path();
    let (descriptor, producer, bytes) =
        read_descriptor(input, descriptor_path, descriptor_sha256, limits)?;
    let captured: IndexPin = store
        .retained_native_pin_for(&descriptor.source_revision, &descriptor.source_set.id)
        .map_err(|error| {
            if error.to_string().contains("capture_unavailable") {
                anyhow::anyhow!("capture_unavailable: captured revision not retained")
            } else {
                error
            }
        })?;
    store.with_native_reader(captured, |reader| {
        let header = reader.header()?;
        Ok(descriptor.bind_header(&input.project_roots, &header.source_set, &header.revision)?)
    })?;
    descriptor.check_pages(limits)?;
    descriptor.check_artifacts(limits)?;
    descriptor.check_extensions(limits)?;
    descriptor.check_paths(root)?;
    let native_config = store.retained_native_components_at(captured)?.1;
    let module_roots = scip_raw::ModuleRoots::from_native_config(&native_config);
    // Staging a full batch without a sidecar reads no claim by digest, proof ID or symbol, so
    // those indexes are built after the rows (#2093). A delta and a sidecar's check read by them.
    let indexes_last = descriptor.delta.is_none() && descriptor.extensions.is_none();
    #[cfg(feature = "test-support")]
    let indexes_last = indexes_last && !super::testing::stage_indexes_first();
    let create = if indexes_last {
        Stage::create_for_load
    } else {
        Stage::create
    };
    let mut stage = create(
        &store.semantic_stage_parent()?,
        owner.request_id,
        owner.incarnation,
    )?;
    let passes = Passes {
        descriptor: &descriptor,
        producer: &producer,
        limits,
        cancel,
        budget: stage.budget(limits),
        module_roots: &module_roots,
        native_config: &native_config,
        expansions: std::cell::Cell::new(crate::expansions::Budget::of(limits)),
    };
    let mut inputs = FileInputs { root };
    passes.begin(stage.conn()?, &bytes, descriptor_sha256)?;
    timer.mark("descriptor");
    let delta = match descriptor.delta {
        Some(_) => Some(super::delta::admit_base(
            store,
            &descriptor,
            &producer,
            stage.conn()?,
            cancel,
        )?),
        None => None,
    };
    timer.mark("delta_base");
    let cargo_targets = store.with_native_reader(captured, |reader| {
        let mut native = ReaderSource {
            reader,
            stream: Some(reader.inventory()?),
        };
        passes.source_pass(stage.conn()?, &mut inputs, &mut native, counters)
    })?;
    timer.mark("source_pass");
    passes.coverage_pass(stage.conn()?, &mut inputs, counters)?;
    timer.mark("coverage_pass");
    let dir = stage.dir().to_owned();
    store.with_native_reader(captured, |reader| {
        let mut native = ReaderSource {
            reader,
            stream: None,
        };
        passes.artifact_pass(
            &dir,
            stage.conn()?,
            &mut inputs,
            &mut native,
            &cargo_targets,
            counters,
        )?;
        timer.mark("artifact_pass");
        if let Some(base) = &delta {
            super::delta::base_artifact_pass(
                &passes,
                store,
                base,
                &dir,
                stage.conn()?,
                &mut native,
                &cargo_targets,
                counters,
            )?;
            check_assigned_documents(stage.conn()?)?;
            timer.mark("base_artifact_pass");
        }
        Ok(())
    })?;
    if indexes_last {
        crate::store::staging::build_claim_indexes(stage.conn()?, &mut || {
            check_cancel(cancel)?;
            Ok(passes.budget.check()?)
        })?;
        #[cfg(feature = "test-support")]
        super::testing::note_late_stage_indexes();
        timer.mark("claim_indexes");
    }
    Ok(AdmittedBatch::new(
        AdmissionProof::admitted(),
        stage,
        descriptor,
        descriptor_sha256.to_owned(),
        producer,
        captured,
    ))
}

#[cfg(test)]
mod generated_use_tests {
    use super::*;
    use crate::{expansions::TriggerSpans, native_records::Range};

    fn triggers(ranges: impl IntoIterator<Item = (usize, usize)>) -> Vec<TriggerSpans> {
        let mut ranges: Vec<_> = ranges.into_iter().collect();
        ranges.sort_unstable();
        ranges
            .into_iter()
            .map(|(start, end)| TriggerSpans {
                range: Range { start, end },
                annotated: None,
            })
            .collect()
    }

    #[test]
    fn nested_triggers_agree_with_a_pairwise_scan() {
        let mut state = 7_u64;
        let mut next = |bound: u64| {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            ((state >> 33) % bound) as usize
        };
        for count in 0..200 {
            let spans = triggers((0..count % 12).map(|_| {
                let start = next(12);
                (start, start + 1 + next(6))
            }));
            let holds = |outer: &TriggerSpans, inner: &TriggerSpans| {
                outer.range.start <= inner.range.start && inner.range.end <= outer.range.end
            };
            let expected: Vec<bool> = (0..spans.len())
                .map(|at| (0..spans.len()).any(|o| o != at && holds(&spans[o], &spans[at])))
                .collect();
            assert_eq!(nested_triggers(&spans, || Ok(())).unwrap(), expected);
        }
    }

    #[test]
    fn many_sibling_triggers_are_each_inspected_once() {
        const SIBLINGS: usize = crate::expansions::MAX_TRIGGERS;
        let spans = triggers((0..SIBLINGS).map(|at| (10 * at, 10 * at + 9)));
        let mut inspected = 0;
        let nested = nested_triggers(&spans, || {
            inspected += 1;
            Ok(())
        });
        assert_eq!(nested.unwrap(), vec![false; SIBLINGS]);
        assert_eq!(inspected, SIBLINGS);
    }

    /// A stage's `claims`, each declaring a symbol of one of `packages`.
    fn declared(packages: &[&str]) -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("CREATE TABLE claims(artifact INTEGER, symbol TEXT, presence INTEGER)")
            .unwrap();
        for package in packages {
            conn.execute(
                "INSERT INTO claims VALUES(0,?1,?2)",
                params![symbol(package), crate::store::staging::PRESENCE_DECLARED],
            )
            .unwrap();
        }
        conn
    }

    fn symbol(package: &str) -> String {
        format!("rust-analyzer cargo {package} 0.1.0 helper().")
    }

    fn budget(memory: u64) -> crate::expansions::Budget {
        crate::expansions::Budget {
            memory,
            ..Default::default()
        }
    }

    /// The package filter reserves each entry before it keeps it: a budget one byte short is
    /// refused, both while it reads the artifact's packages and when it remembers a symbol.
    #[test]
    fn the_package_filter_is_refused_before_it_exceeds_its_memory() {
        let conn = declared(&["one", "other"]);
        let targets = scip_raw::CargoTargets::default();
        let cancel = CancelFlag::default();
        let mut ample = budget(u64::MAX);
        let read = CheckoutPackages::new(&conn, 0, &targets, &mut ample, &cancel).unwrap();
        let needed = read.held;
        assert_eq!(ample.memory, u64::MAX - needed);
        assert!(needed > 0);

        let refused = |error: anyhow::Error| {
            assert_eq!(
                error.downcast_ref::<ScipCaptureError>(),
                Some(&ScipCaptureError::LimitExceeded("extension memory".into()))
            );
        };
        let short = CheckoutPackages::new(&conn, 0, &targets, &mut budget(needed - 1), &cancel);
        refused(short.err().unwrap());

        let mut exact = budget(needed);
        let mut packages = CheckoutPackages::new(&conn, 0, &targets, &mut exact, &cancel).unwrap();
        assert_eq!(exact.memory, 0);
        let (one, absent) = (symbol("one"), symbol("absent"));
        refused(packages.holds(&one, &mut exact).unwrap_err().into());
        assert!(packages.known.is_empty(), "nothing is kept unreserved");
        assert_eq!(packages.held, needed);
        let mut more = budget(1 << 20);
        assert!(packages.holds(&one, &mut more).unwrap());
        assert!(!packages.holds(&absent, &mut more).unwrap());
        assert_eq!(packages.held - needed, (1 << 20) - more.memory);
    }

    #[test]
    fn the_package_filter_stops_when_cancelled() {
        let conn = declared(&["one"]);
        let targets = scip_raw::CargoTargets::default();
        let cancel = CancelFlag::default();
        cancel.store(true, Ordering::Relaxed);
        let error = CheckoutPackages::new(&conn, 0, &targets, &mut budget(u64::MAX), &cancel)
            .err()
            .unwrap();
        assert_eq!(
            error.downcast_ref::<ScipCaptureError>(),
            Some(&ScipCaptureError::Cancelled)
        );
    }
}

#[cfg(test)]
mod artifact_reader_tests {
    use super::*;
    use crate::scip_raw::decode_streaming;
    use std::sync::{Arc, atomic::AtomicBool};

    struct FailingReader {
        prefix: std::io::Cursor<Vec<u8>>,
    }

    impl Read for FailingReader {
        fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
            let read = self.prefix.read(buffer)?;
            if read == 0 {
                Err(std::io::Error::from_raw_os_error(5))
            } else {
                Ok(read)
            }
        }
    }

    fn decode(reader: &mut dyn Read, length: u64) -> Result<()> {
        let module_roots = scip_raw::ModuleRoots::from_native_config(&[]);
        let cargo_targets = scip_raw::CargoTargetsBuilder::from_native_config(&[])
            .finish(&mut |path| anyhow::bail!("{path} was not queued"))
            .unwrap();
        let artifact = AuthenticatedArtifact {
            artifact_hash: "",
            producer_id: "",
            producer_version: "",
            source_set_id: "",
            source_revision: "",
            position_encoding: 1,
            protocol_version: 0,
            text_document_encoding: 1,
            project_root_uri: "",
            module_roots: &module_roots,
            cargo_targets: &cargo_targets,
            assigned_documents: 0,
        };
        let cancel = Arc::new(AtomicBool::new(false));
        with_artifact_reader(reader, |reader| {
            decode_streaming(
                reader,
                length,
                &artifact,
                &mut |_, _| Err(admission("unexpected document")),
                &mut BatchCounters::default(),
                &BatchLimits::PRODUCTION,
                &mut scip_raw::VecSink::default(),
                &cancel,
            )
            .map(|_| ())
        })
    }

    #[test]
    fn staged_artifact_reads_preserve_io_errors_without_reclassifying_invalid_bytes() {
        // Fail the tag read, then the metadata unit read after its tag and length.
        for prefix in [vec![], vec![0x0a, 0x01]] {
            let error = decode(
                &mut FailingReader {
                    prefix: std::io::Cursor::new(prefix),
                },
                3,
            )
            .unwrap_err();
            assert_eq!(
                error
                    .downcast_ref::<std::io::Error>()
                    .unwrap()
                    .raw_os_error(),
                Some(5)
            );
        }
        for bytes in [vec![], vec![0xff]] {
            let error = decode(&mut std::io::Cursor::new(bytes), 1).unwrap_err();
            assert!(matches!(
                error.downcast_ref::<ScipCaptureError>(),
                Some(ScipCaptureError::InvalidArtifact(_))
            ));
            assert!(error.downcast_ref::<std::io::Error>().is_none());
        }
    }
}
