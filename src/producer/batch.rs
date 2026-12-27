//! Trellis writes the import manifest itself (AC13): the batch descriptor and its pages are
//! generated from the retained native revision and a producer's artifact, so the existing #61
//! admission path validates and publishes them unchanged.

use super::profiles::{self, GenerationTable, Target};
use super::worktree::RetainedInputs;
use super::{PRODUCER_OUTPUT_INVALID, TrustProfile};
use crate::producer_records::BuildOutputOmission;
use crate::{
    native_evidence as native,
    scip_admission::PinnedProducer,
    scip_raw::{self, DECODER_VERSION},
    semantic_batch::{
        BatchLimits, StageInput,
        descriptor::{
            ArtifactEntry, Descriptor, DescriptorComponents, DescriptorMetadata,
            DescriptorProducer, DescriptorSourceSet, ExtensionEntry, FORMAT_VERSION, Generation,
            GenerationOrigin, GenerationTrust, PageEntry, PageKind, SourceManifestHasher, Totals,
        },
    },
    store::NativeReader,
};
use anyhow::{Context, Result, bail, ensure};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeSet,
    fs,
    io::{Read, Write},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::{Path, PathBuf},
};

/// The artifact's place under a generation directory.
pub const ARTIFACT_PATH: &str = "out/index.scip";
/// The frozen copy a batch names instead when the producer's group may still be running.
pub const SNAPSHOT_PATH: &str = "snapshot/index.scip";
/// The sidecar Trellis composes for the batch's whole artifact (#1690 B1a), which the
/// descriptor names.
pub const SNAPSHOT_EXPANSIONS_PATH: &str = "snapshot/index.rax.json";
/// The build output directories of a scip-java artifact's generated sources (#1510): Gradle's
/// `build/` and Maven's `target/`. A configured Gradle `buildDir` is added when it is readable.
pub const BUILD_OUTPUT_DIRS: [&str; 2] = ["build", "target"];
const BATCH_DIR: &str = "batch";
/// Documents an artifact may name.
const MAX_SCANNED_DOCUMENTS: usize = 100_000;
/// Longest document path the scan accepts.
const MAX_PATH_BYTES: usize = 4096;
/// Bytes a page may use besides its rows.
const PAGE_OVERHEAD_BYTES: u64 = 256;

fn invalid(detail: &str) -> anyhow::Error {
    anyhow::anyhow!("{PRODUCER_OUTPUT_INVALID}: {detail}")
}

/// Longest producer version text a batch records from an artifact.
const MAX_TOOL_VERSION_BYTES: usize = 128;

/// What the manifest needs from an artifact: its project root, the version its producer
/// reports and the documents it names.
#[derive(Debug, Default, Eq, PartialEq)]
pub struct ArtifactScan {
    pub project_root: String,
    /// The bytes of `Metadata.tool_info.version`; empty when the artifact carries none.
    pub tool_version: Vec<u8>,
    pub documents: BTreeSet<String>,
}

enum Field<'a> {
    Varint,
    Bytes(&'a [u8]),
    Fixed,
}

fn varint(bytes: &[u8], at: &mut usize) -> Result<u64> {
    let mut value = 0_u64;
    for shift in (0..70).step_by(7) {
        let byte = *bytes.get(*at).ok_or_else(|| invalid("artifact wire"))?;
        *at += 1;
        if shift == 63 && byte > 1 {
            return Err(invalid("artifact wire"));
        }
        value |= u64::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            return Ok(value);
        }
    }
    Err(invalid("artifact wire"))
}

fn for_each_field(bytes: &[u8], mut visit: impl FnMut(u64, Field<'_>) -> Result<()>) -> Result<()> {
    let mut at = 0;
    while at < bytes.len() {
        let tag = varint(bytes, &mut at)?;
        let number = tag >> 3;
        let field = match tag & 7 {
            0 => {
                varint(bytes, &mut at)?;
                Field::Varint
            }
            1 | 5 => {
                let width = if tag & 7 == 1 { 8 } else { 4 };
                ensure!(at + width <= bytes.len(), invalid("artifact wire"));
                at += width;
                Field::Fixed
            }
            2 => {
                let len = usize::try_from(varint(bytes, &mut at)?)
                    .map_err(|_| invalid("artifact wire"))?;
                let end = at
                    .checked_add(len)
                    .filter(|end| *end <= bytes.len())
                    .ok_or_else(|| invalid("artifact wire"))?;
                let slice = &bytes[at..end];
                at = end;
                Field::Bytes(slice)
            }
            _ => return Err(invalid("artifact wire")),
        };
        visit(number, field)?;
    }
    Ok(())
}

fn utf8(bytes: &[u8]) -> Result<&str> {
    std::str::from_utf8(bytes).map_err(|_| invalid("artifact text"))
}

/// Reads `Metadata.project_root` (Index field 1, Metadata field 3), `ToolInfo.version`
/// (Metadata field 2, ToolInfo field 2) and every `Document.relative_path` (Index field 2,
/// Document field 1). Bounded by the artifact size, 100,000 documents and 4096-byte paths; a
/// malformed artifact is `producer_output_invalid`.
pub fn scan_artifact(bytes: &[u8]) -> Result<ArtifactScan> {
    ensure!(
        bytes.len() as u64 <= BatchLimits::PRODUCTION.artifact_bytes,
        "limit_exceeded: producer artifact bytes"
    );
    let mut scan = ArtifactScan::default();
    for_each_field(bytes, |number, field| {
        match (number, field) {
            (1, Field::Bytes(metadata)) => for_each_field(metadata, |number, field| {
                match (number, field) {
                    (2, Field::Bytes(tool)) => for_each_field(tool, |number, field| {
                        if let (2, Field::Bytes(version)) = (number, field) {
                            scan.tool_version = version.to_vec();
                        }
                        Ok(())
                    })?,
                    (3, Field::Bytes(root)) => scan.project_root = utf8(root)?.to_owned(),
                    _ => {}
                }
                Ok(())
            })?,
            (2, Field::Bytes(document)) => {
                let mut path = None;
                for_each_field(document, |number, field| {
                    if let (1, Field::Bytes(relative)) = (number, field) {
                        ensure!(relative.len() <= MAX_PATH_BYTES, invalid("document path"));
                        path = Some(utf8(relative)?.to_owned());
                    }
                    Ok(())
                })?;
                let path = path.ok_or_else(|| invalid("document without path"))?;
                scan.documents.insert(path);
                ensure!(
                    scan.documents.len() <= MAX_SCANNED_DOCUMENTS,
                    invalid("artifact documents")
                );
            }
            _ => {}
        }
        Ok(())
    })?;
    Ok(scan)
}

/// `bytes` without every document after the first with the same `relative_path`, in the
/// order the artifact holds them, or `None` when no path repeats (#1511). Every other field
/// is kept byte for byte, in order.
pub fn first_documents(bytes: &[u8]) -> Result<Option<Vec<u8>>> {
    ensure!(
        bytes.len() as u64 <= BatchLimits::PRODUCTION.artifact_bytes,
        "limit_exceeded: producer artifact bytes"
    );
    let mut seen = BTreeSet::new();
    let mut repeated = false;
    let mut kept = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        let start = at;
        let tag = varint(bytes, &mut at)?;
        let mut document = None;
        match tag & 7 {
            0 => {
                varint(bytes, &mut at)?;
            }
            1 | 5 => {
                let width = if tag & 7 == 1 { 8 } else { 4 };
                ensure!(at + width <= bytes.len(), invalid("artifact wire"));
                at += width;
            }
            2 => {
                let len = usize::try_from(varint(bytes, &mut at)?)
                    .map_err(|_| invalid("artifact wire"))?;
                let end = at
                    .checked_add(len)
                    .filter(|end| *end <= bytes.len())
                    .ok_or_else(|| invalid("artifact wire"))?;
                if tag >> 3 == 2 {
                    document = Some(&bytes[at..end]);
                }
                at = end;
            }
            _ => return Err(invalid("artifact wire")),
        }
        if let Some(document) = document {
            let mut path = None;
            for_each_field(document, |number, field| {
                if let (1, Field::Bytes(relative)) = (number, field) {
                    path = Some(relative.to_vec());
                }
                Ok(())
            })?;
            if let Some(path) = path
                && !seen.insert(path)
            {
                repeated = true;
                continue;
            }
            ensure!(
                seen.len() <= MAX_SCANNED_DOCUMENTS,
                invalid("artifact documents")
            );
        }
        kept.extend_from_slice(&bytes[start..at]);
    }
    Ok(repeated.then_some(kept))
}

/// Whether the index at `path` names a document: its top-level fields are read in order up to
/// the first `Index.documents` field (2), skipping each other field's payload unread, and that
/// one document frame must lie wholly inside the file and hold a non-empty UTF-8
/// `relative_path` (field 1) of at most `MAX_PATH_BYTES`. Only that frame's other fields are
/// skipped, and only the path's bytes are read. A file that cannot be read, or whose top level
/// is not well-formed up to there, names none.
pub fn names_a_document(path: &Path) -> bool {
    use std::io::{BufReader, Read, Seek, SeekFrom};
    /// A varint, refused as [`varint`] refuses it: past 64 bits, or more than ten bytes.
    fn varint(reader: &mut impl Read) -> Option<u64> {
        let mut value = 0_u64;
        for shift in (0..64).step_by(7) {
            let mut byte = [0_u8];
            reader.read_exact(&mut byte).ok()?;
            if shift == 63 && byte[0] > 1 {
                return None;
            }
            value |= u64::from(byte[0] & 0x7f) << shift;
            if byte[0] & 0x80 == 0 {
                return Some(value);
            }
        }
        None
    }
    /// Skip `len` bytes, which must end at or before `end`.
    fn skip(reader: &mut (impl Read + Seek), len: u64, end: u64) -> Option<()> {
        let at = reader.stream_position().ok()?;
        let to = at.checked_add(len).filter(|to| *to <= end)?;
        reader.seek(SeekFrom::Start(to)).ok()?;
        Some(())
    }
    /// Whether the document frame from the current position to `end` holds a path.
    fn document_path(reader: &mut (impl Read + Seek), end: u64) -> Option<bool> {
        while reader.stream_position().ok()? < end {
            let tag = varint(reader)?;
            match (tag >> 3, tag & 7) {
                (1, 2) => {
                    let len = varint(reader)?;
                    let at = reader.stream_position().ok()?;
                    if len == 0
                        || len > MAX_PATH_BYTES as u64
                        || at.checked_add(len).is_none_or(|to| to > end)
                    {
                        return Some(false);
                    }
                    let mut bytes = vec![0_u8; len as usize];
                    reader.read_exact(&mut bytes).ok()?;
                    return Some(std::str::from_utf8(&bytes).is_ok());
                }
                (_, 0) => {
                    varint(reader)?;
                }
                (_, 1) => skip(reader, 8, end)?,
                (_, 2) => {
                    let len = varint(reader)?;
                    skip(reader, len, end)?;
                }
                (_, 5) => skip(reader, 4, end)?,
                _ => return None,
            }
        }
        Some(false)
    }
    let Ok(file) = fs::File::open(path) else {
        return false;
    };
    let Ok(size) = file.metadata().map(|meta| meta.len()) else {
        return false;
    };
    let mut reader = BufReader::new(file);
    while let Some(tag) = varint(&mut reader) {
        let named = match (tag >> 3, tag & 7) {
            (2, 2) => {
                return varint(&mut reader)
                    .and_then(|len| {
                        let end = reader.stream_position().ok()?.checked_add(len)?;
                        if end > size {
                            return None;
                        }
                        document_path(&mut reader, end)
                    })
                    .unwrap_or(false);
            }
            (_, 0) => varint(&mut reader).map(|_| ()),
            (_, 2) => varint(&mut reader).and_then(|len| skip(&mut reader, len, size)),
            _ => None,
        };
        if named.is_none() {
            return false;
        }
    }
    false
}

/// The generation object a Trellis run records for its table row.
pub fn run_generation(
    table: &GenerationTable,
    origin: GenerationOrigin,
    generation_id: &str,
) -> Generation {
    Generation {
        origin,
        generation_id: generation_id.to_owned(),
        trust_profile: table.trust_profile.map(|trust| match trust {
            TrustProfile::Restricted => GenerationTrust::Restricted,
            TrustProfile::Trusted => GenerationTrust::Trusted,
        }),
        runtime: table.runtime.clone(),
        observed: table.observed.clone(),
        asserted: table.asserted.clone(),
        resident_fallback: None,
        single_project: false,
    }
}

/// The generation object of an owner-configured pickup: nothing observed.
pub fn pickup_generation(generation_id: &str) -> Generation {
    run_generation(
        &profiles::pickup_generation(),
        GenerationOrigin::OwnerPickup,
        generation_id,
    )
}

/// The pin and artifact languages of a producer name, or `None` for a name that is neither
/// pinned nor the registered test stub.
pub fn pickup_target(producer: &str) -> Option<(PinnedProducer, &'static [&'static str])> {
    let target = Target::parse(producer, profiles::Stub::from_env().is_some())?;
    Some((target.pin()?, target.languages()))
}

/// Everything `write_batch` needs besides the retained revision.
pub struct BatchSpec<'a> {
    pub pin: &'a PinnedProducer,
    /// The languages the artifact covers; each is one of the pin's.
    pub languages: &'a [&'a str],
    pub workspace: &'a Path,
    /// The canonical generation directory; the artifact is at `ARTIFACT_PATH` under it.
    pub dir: &'a Path,
    pub generation: Generation,
    /// Freeze the artifact bytes this batch was written from into `SNAPSHOT_PATH`, a file
    /// only Trellis writes, and name that in the descriptor (#624).
    pub snapshot: bool,
    /// Write a delta batch on this base instead of a full one (#1416).
    pub delta: Option<DeltaSpec>,
    /// The nested Cargo workspace roots' output appended to the artifact (#1636).
    pub nested: Option<&'a NestedPart>,
    /// What a run hands batch writing for the expansion sidecar (#1690 B1a, B2). `None` outside
    /// a run.
    pub expansions: Option<Expansions<'a>>,
}

/// A run's expansion handoff to batch writing (#1690).
#[derive(Clone, Copy, Debug)]
pub struct Expansions<'a> {
    /// The producer's own artifact's sidecar, as a resident protocol-2 use validated and handed
    /// it off (B1a): the only way its documents' entries are `resident`. `None` for a root
    /// that ran its batch command, whose documents' entries are `bare`.
    pub root: Option<&'a crate::expansions::ValidatedSidecar>,
    /// What the run's expansion budget has left (B2): composing the batch's sidecar reserves
    /// its decode of the root's entries and its output from it.
    pub budget: crate::expansions::Budget,
}

/// What the nested Cargo workspace roots of a run add to its artifact (#1636): `Index` fields
/// appended to the producer's own artifact, so the batch keeps one artifact and publishes in
/// one transaction. Protobuf concatenation merges them: their documents follow the producer's.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct NestedPart {
    /// Serialized `Index` fields: documents, and metadata when `alone`.
    pub bytes: Vec<u8>,
    /// The producer phase wrote no artifact: a delta that inherits every root workspace
    /// document carries only nested documents.
    pub alone: bool,
    /// Every document a planned nested root owns. They come from the nested roots' own
    /// analyses only: a copy in the producer's own artifact (a checkout-root crate that loads
    /// a nested crate by path) is dropped, so no document is emitted twice.
    pub owned: BTreeSet<String>,
    /// The expansion sidecar entries of the roots whose part has one (#1690 B1a): a resident
    /// session's (`resident`) or a cache hit's that stored one (`cache`), in checkout paths. A
    /// root's documents without an entry are `bare`.
    pub expansions: Vec<crate::expansions::Entry>,
    /// What those entries hold of the run's expansion budget (#1690 B2). When they are dropped
    /// their live memory is returned; their bytes and records stay charged.
    pub charge: crate::expansions::Budget,
}

/// A delta batch's base and the documents the producer re-emitted (#1416). A re-emitted
/// document is covered when the artifact has it and excluded `failed` when it does not, as a
/// full run gives it; every other requested-language document at the capture is inherited,
/// which admission accepts only for documents unchanged since the base's capture.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DeltaSpec {
    pub base: crate::batch_descriptor::DeltaBase,
    pub reemitted: BTreeSet<String>,
    /// The base carries an expansion sidecar (#1690 B3). The delta then carries one too, with
    /// `bare` entries for its documents of parts without one, so that its inherited documents
    /// keep the base's entries.
    pub base_expansions: bool,
}

/// A batch ready to import.
#[derive(Debug, Eq, PartialEq)]
pub struct WrittenBatch {
    pub descriptor: PathBuf,
    pub descriptor_sha256: String,
    pub source_revision: String,
    /// The build output documents dropped before admission (#1510), when any were.
    pub build_output_omitted: Option<BuildOutputOmission>,
}

/// The Gradle `buildDir` the root `build.gradle` or `build.gradle.kts` text configures, when it
/// is a plain literal relative directory (#1510). Only a whole line in one of these forms counts,
/// with `"` or `'` quotes and an optional `;`:
/// `buildDir = "x"`, `buildDir = file("x")`, `layout.buildDirectory = file("x")`,
/// `layout.buildDirectory = layout.projectDirectory.dir("x")`, and the `.set(...)` forms of the
/// last two. Any other line that assigns `buildDir` or `layout.buildDirectory`, interpolation, an
/// absolute path, `..`, or two different values make it unreadable, and `None` is returned. A
/// comment, a string or any other line adds nothing: the lines are read through the shared
/// lexical pass ([`super::gradle_text::mask`]), so an assignment inside a comment or a
/// triple-quoted string is not code. `kotlin` is true for a `build.gradle.kts`. Nothing is
/// evaluated.
pub fn configured_build_dir(text: &str, kotlin: bool) -> Option<String> {
    let masked = super::gradle_text::mask(text, kotlin);
    // A possible slashy string makes the code uncertain: no configured directory is inferred.
    if masked.uncertain {
        return None;
    }
    let mut found: Option<String> = None;
    for (code, line) in masked
        .code
        .split('\n')
        .zip(masked.code_and_strings.split('\n'))
    {
        let line = line.trim();
        // The assigned name must be code, not text in a string.
        let code = code.trim();
        if !(code.starts_with("buildDir") || code.starts_with("layout.buildDirectory")) {
            continue;
        }
        let line = line.strip_suffix(';').unwrap_or(line).trim_end();
        let (literal_allowed, rest) = if let Some(rest) = line.strip_prefix("buildDir") {
            (true, rest)
        } else if let Some(rest) = line.strip_prefix("layout.buildDirectory") {
            (false, rest)
        } else {
            continue;
        };
        // A longer name, such as `buildDirName`, is another variable.
        if rest.starts_with(|c: char| c.is_alphanumeric() || c == '_') {
            continue;
        }
        let value = match rest.trim_start() {
            // `buildDirectory.get()` and the like are reads, not assignments.
            rest if rest.starts_with('=') && !rest.starts_with("==") => {
                assigned_dir(rest[1..].trim(), literal_allowed)
            }
            rest if rest.starts_with(".set(") && rest.ends_with(')') => {
                assigned_dir(rest[".set(".len()..rest.len() - 1].trim(), false)
            }
            rest if rest.is_empty() || rest.starts_with('.') || rest.starts_with('=') => continue,
            // `buildDir "x"` and other spellings are not recognized.
            _ => return None,
        };
        let value = value?;
        let value = value.trim_start_matches("./").trim_end_matches('/');
        let readable = !value.is_empty()
            && !value.starts_with('/')
            && !value.contains(['$', '\\', '{', '}', '"', '\''])
            && value
                .split('/')
                .all(|part| !part.is_empty() && part != "." && part != "..");
        if !readable {
            return None;
        }
        match &found {
            Some(other) if other != value => return None,
            _ => found = Some(value.to_owned()),
        }
    }
    found
}

/// The directory a supported right-hand side names: `file("x")`,
/// `layout.projectDirectory.dir("x")`, or, when `literal_allowed`, `"x"` itself. Anything else
/// is `None`.
fn assigned_dir(rhs: &str, literal_allowed: bool) -> Option<&str> {
    for call in ["file(", "layout.projectDirectory.dir("] {
        if let Some(inner) = rhs
            .strip_prefix(call)
            .and_then(|rest| rest.strip_suffix(')'))
        {
            return string_literal(inner.trim());
        }
    }
    if literal_allowed {
        return string_literal(rhs);
    }
    None
}

/// The text of `token` when it is exactly one `"..."` or `'...'` literal.
fn string_literal(token: &str) -> Option<&str> {
    let quote = token.chars().next().filter(|c| *c == '"' || *c == '\'')?;
    let inner = token.strip_prefix(quote)?.strip_suffix(quote)?;
    (!inner.contains(quote)).then_some(inner)
}

/// The build output directories of `inputs`' root Gradle build file: Gradle's `build`,
/// Maven's `target`, and a readable configured `buildDir`.
pub fn build_output_dirs(inputs: &RetainedInputs) -> Vec<String> {
    let mut dirs: Vec<String> = BUILD_OUTPUT_DIRS.map(str::to_owned).to_vec();
    for input in &inputs.config {
        if matches!(input.path.as_str(), "build.gradle" | "build.gradle.kts")
            && let Some(dir) = configured_build_dir(
                &String::from_utf8_lossy(&input.bytes),
                input.path.ends_with(".kts"),
            )
            && !dirs.contains(&dir)
        {
            dirs.push(dir);
        }
    }
    dirs
}

/// Whether `path` is under a directory `dir` of the checkout or of any module in it.
pub fn under_build_output(path: &str, dirs: &[String]) -> bool {
    dirs.iter().any(|dir| {
        path.strip_prefix(dir.as_str())
            .is_some_and(|rest| rest.starts_with('/'))
            || path.contains(&format!("/{dir}/"))
    })
}

/// `artifact` without the `Document` messages (Index field 2) whose `relative_path` is in
/// `drop`. Every other field keeps its exact bytes.
pub fn without_documents(artifact: &[u8], drop: &BTreeSet<String>) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(artifact.len());
    let mut at = 0;
    while at < artifact.len() {
        let start = at;
        let tag = varint(artifact, &mut at)?;
        match tag & 7 {
            0 => {
                varint(artifact, &mut at)?;
            }
            1 | 5 => {
                let width = if tag & 7 == 1 { 8 } else { 4 };
                ensure!(at + width <= artifact.len(), invalid("artifact wire"));
                at += width;
            }
            2 => {
                let len = usize::try_from(varint(artifact, &mut at)?)
                    .map_err(|_| invalid("artifact wire"))?;
                let end = at
                    .checked_add(len)
                    .filter(|end| *end <= artifact.len())
                    .ok_or_else(|| invalid("artifact wire"))?;
                let body = &artifact[at..end];
                at = end;
                if tag >> 3 == 2 {
                    let mut path = None;
                    for_each_field(body, |number, field| {
                        if let (1, Field::Bytes(relative)) = (number, field) {
                            path = Some(utf8(relative)?.to_owned());
                        }
                        Ok(())
                    })?;
                    if path.is_some_and(|path| drop.contains(&path)) {
                        continue;
                    }
                }
            }
            _ => return Err(invalid("artifact wire")),
        }
        out.extend_from_slice(&artifact[start..at]);
    }
    Ok(out)
}

struct Pages {
    kind: PageKind,
    prefix: &'static str,
    rows: Vec<serde_json::Value>,
    row_bytes: u64,
    entries: Vec<PageEntry>,
    limits: BatchLimits,
}

impl Pages {
    fn new(kind: PageKind, prefix: &'static str) -> Self {
        Self {
            kind,
            prefix,
            rows: Vec::new(),
            row_bytes: 0,
            entries: Vec::new(),
            limits: BatchLimits::PRODUCTION,
        }
    }

    fn push(&mut self, dir: &Path, row: serde_json::Value) -> Result<()> {
        let len = serde_json::to_vec(&row)?.len() as u64 + 1;
        if !self.rows.is_empty()
            && (self.rows.len() as u64 >= self.limits.page_rows
                || self.row_bytes + len + PAGE_OVERHEAD_BYTES > self.limits.page_bytes)
        {
            self.flush(dir)?;
        }
        self.rows.push(row);
        self.row_bytes += len;
        Ok(())
    }

    fn flush(&mut self, dir: &Path) -> Result<()> {
        if self.rows.is_empty() {
            return Ok(());
        }
        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        struct File<'a> {
            format_version: u8,
            kind: PageKind,
            ordinal: usize,
            rows: &'a [serde_json::Value],
        }
        let ordinal = self.entries.len();
        let bytes = serde_json::to_vec(&File {
            format_version: FORMAT_VERSION,
            kind: self.kind,
            ordinal,
            rows: &self.rows,
        })?;
        let name = format!("{}-{ordinal:04}.json", self.prefix);
        write_new(&dir.join(&name), &bytes)?;
        self.entries.push(PageEntry {
            kind: self.kind,
            ordinal: ordinal as u32,
            relative_path: format!("{BATCH_DIR}/{name}"),
            byte_length: bytes.len() as u64,
            sha256: scip_raw::sha(&bytes),
            row_count: self.rows.len() as u64,
        });
        self.rows.clear();
        self.row_bytes = 0;
        Ok(())
    }
}

pub(crate) fn write_new(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .with_context(|| format!("create {}", path.display()))?;
    file.write_all(bytes)?;
    file.sync_all()?;
    Ok(())
}

/// Reads the artifact under the generation directory, hashing it as it goes.
fn read_artifact(dir: &Path) -> Result<(Vec<u8>, String)> {
    let bytes = read_bounded(
        &dir.join(ARTIFACT_PATH),
        BatchLimits::PRODUCTION.artifact_bytes,
    )?;
    let sha256 = hex::encode(Sha256::digest(&bytes));
    Ok((bytes, sha256))
}

/// The bytes of the regular file `path`, opened without following a symlink, read through at
/// most `limit` bytes: the read itself enforces the bound, so a file that grows meanwhile is
/// `limit_exceeded`, never read past it. A missing file is `producer_output_missing`.
pub fn read_bounded(path: &Path, limit: u64) -> Result<Vec<u8>> {
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)
        .map_err(|_| anyhow::anyhow!("producer_output_missing: no artifact"))?;
    ensure!(
        file.metadata()?.is_file(),
        invalid("artifact is not a file")
    );
    let mut bytes = Vec::new();
    file.take(limit + 1).read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() as u64 <= limit,
        "limit_exceeded: producer artifact bytes"
    );
    Ok(bytes)
}

/// Writes `batch/descriptor.json` and its pages under `spec.dir` from the retained revision
/// `reader` reads and the artifact at `ARTIFACT_PATH`.
///
/// Every inventory document gets a source row. Documents of the pin's languages get a
/// coverage row: covered by the artifact when it names the document, `failed` when it is the
/// one of the artifact's languages and the artifact omits it, and `notRequested` for any other
/// language.
pub fn write_batch(reader: &NativeReader<'_>, spec: &BatchSpec<'_>) -> Result<WrittenBatch> {
    let (mut artifact, mut artifact_sha256) = match spec.nested {
        Some(nested) if nested.alone => (Vec::new(), String::new()),
        _ => read_artifact(spec.dir)?,
    };
    // A nested root's documents come only from its own analysis (#1636).
    let mut dropped_owned = false;
    if let Some(nested) = spec
        .nested
        .filter(|nested| !nested.alone && !nested.owned.is_empty())
    {
        let copies: BTreeSet<String> = scan_artifact(&artifact)?
            .documents
            .intersection(&nested.owned)
            .cloned()
            .collect();
        if !copies.is_empty() {
            artifact = without_documents(&artifact, &copies)?;
            artifact_sha256 = hex::encode(Sha256::digest(&artifact));
            dropped_owned = true;
        }
    }
    // The nested roots' documents follow the producer's own (#1636), in a copy only Trellis
    // writes, as the snapshot slot holds.
    let appended = spec.nested.is_some_and(|nested| !nested.bytes.is_empty());
    if let Some(nested) = spec.nested.filter(|_| appended) {
        artifact.extend_from_slice(&nested.bytes);
        ensure!(
            artifact.len() as u64 <= BatchLimits::PRODUCTION.artifact_bytes,
            "limit_exceeded: producer artifact bytes"
        );
        artifact_sha256 = hex::encode(Sha256::digest(&artifact));
    }
    // scip-typescript 0.4.0 emits a file once for every project that includes it (#1511):
    // the first document emitted wins, as scip-typescript 0.5.1 and later keep it. The kept
    // bytes are frozen into the snapshot the descriptor names.
    let deduplicated = if spec.pin.name == super::ProducerName::ScipTypescript.as_str() {
        first_documents(&artifact)?
    } else {
        None
    };
    if let Some(bytes) = deduplicated.as_ref() {
        artifact_sha256 = hex::encode(Sha256::digest(bytes));
    }
    let deduplicated = match deduplicated {
        Some(bytes) => {
            artifact = bytes;
            true
        }
        None => false,
    };
    let mut scan = scan_artifact(&artifact)?;
    // scip-java names the generated sources of a Gradle or Maven build, under build output
    // directories the checkout's inventory never holds; they are dropped before admission and
    // counted (#1510). A document the inventory holds is never dropped.
    let mut build_output_omitted = None;
    if spec.pin.name == "scip-java" {
        let dirs = build_output_dirs(&RetainedInputs::read(reader)?);
        let mut listed = BTreeSet::new();
        let mut inventory = reader.inventory()?;
        while let Some(document) = inventory.next_document()? {
            listed.insert(document.key.path);
        }
        let drop: BTreeSet<String> = scan
            .documents
            .iter()
            .filter(|path| !listed.contains(*path) && under_build_output(path, &dirs))
            .cloned()
            .collect();
        if !drop.is_empty() {
            artifact = without_documents(&artifact, &drop)?;
            artifact_sha256 = hex::encode(Sha256::digest(&artifact));
            scan.documents.retain(|path| !drop.contains(path));
            build_output_omitted = Some(BuildOutputOmission {
                documents: drop.len() as u64,
                directories: dirs,
            });
        }
    }
    // A frozen copy, and a copy without repeated (#1511) or dropped (#1510) documents, take
    // the snapshot slot, which retention strips like the producer's own output.
    let artifact_path = if spec.snapshot
        || deduplicated
        || build_output_omitted.is_some()
        || spec.nested.is_some_and(|nested| nested.alone)
        || appended
        || dropped_owned
    {
        let dir = spec.dir.join("snapshot");
        fs::DirBuilder::new()
            .mode(0o700)
            .create(&dir)
            .with_context(|| format!("create {}", dir.display()))?;
        write_new(&spec.dir.join(SNAPSHOT_PATH), &artifact)?;
        SNAPSHOT_PATH
    } else {
        ARTIFACT_PATH
    };
    // A delta's artifact holds only documents the producer says it re-emitted (#1417).
    if let Some(delta) = &spec.delta
        && !scan
            .documents
            .iter()
            .all(|path| delta.reemitted.contains(path))
    {
        return Err(invalid("delta artifact outside its re-emitted documents"));
    }
    let generation = &spec.generation;
    let admitted = StageInput::generated(
        spec.workspace,
        generation.origin,
        &generation.generation_id,
        spec.dir,
    )?;
    let project_root = if scan.project_root.is_empty() {
        admitted.project_roots[0].clone()
    } else if admitted.project_roots.contains(&scan.project_root) {
        scan.project_root.clone()
    } else {
        return Err(invalid("project root"));
    };
    ensure!(
        !spec.languages.is_empty()
            && spec.languages.iter().all(|language| spec
                .pin
                .languages
                .iter()
                .any(|l| l == language)),
        invalid("artifact language")
    );
    let mut artifact_languages: Vec<String> =
        spec.languages.iter().map(|l| (*l).to_owned()).collect();
    artifact_languages.sort_by_key(|language| crate::scip_admission::order(language));
    artifact_languages.dedup();

    // A run on a hash-verified executable records the version that executable reported, so
    // the descriptor and the artifact agree by construction (#1126). Every other batch, and an
    // artifact that reports none, records the pin's text, which is the host target's for a
    // producer pinned per target (#1498).
    let producer_version = if generation.records_reported_version() && !scan.tool_version.is_empty()
    {
        let version = utf8(&scan.tool_version)?;
        ensure!(
            version.len() <= MAX_TOOL_VERSION_BYTES && !version.chars().any(char::is_control),
            invalid("tool version")
        );
        version.to_owned()
    } else {
        spec.pin.version.clone()
    };

    let header = reader.header()?;
    let batch_dir = spec.dir.join(BATCH_DIR);
    fs::DirBuilder::new()
        .mode(0o700)
        .create(&batch_dir)
        .with_context(|| format!("create {}", batch_dir.display()))?;

    let mut hasher = SourceManifestHasher::new(&header.source_set.id);
    let mut sources = Pages::new(PageKind::Source, "source");
    let mut coverage = Pages::new(PageKind::Coverage, "coverage");
    let (mut source_documents, mut covered, mut excluded, mut inherited) =
        (0_u64, 0_u64, 0_u64, 0_u64);
    // The captured text hash of each artifact document, for its `bare` sidecar entry (#1690).
    let mut captured_hashes = std::collections::BTreeMap::new();
    let mut inventory = reader.inventory()?;
    while let Some(document) = inventory.next_document()? {
        let native::DocumentKey { language, path, .. } = &document.key;
        hasher.push(language, path, &document.content_hash);
        if scan.documents.contains(path) {
            captured_hashes.insert(path.clone(), document.content_hash.clone());
        }
        source_documents += 1;
        sources.push(
            &batch_dir,
            serde_json::json!({
                "byteLength": document.byte_length,
                "contentHash": document.content_hash,
                "language": language,
                "relativePath": path,
            }),
        )?;
        if !spec.pin.languages.contains(language) {
            continue;
        }
        let (artifact_ordinal, exclusion, inherits) =
            if !spec.languages.contains(&language.as_str()) {
                (None, Some("notRequested"), false)
            } else if scan.documents.contains(path) {
                (Some(0), None, false)
            } else if spec
                .delta
                .as_ref()
                .is_some_and(|delta| !delta.reemitted.contains(path))
            {
                (None, None, true)
            } else {
                (None, Some("failed"), false)
            };
        if artifact_ordinal.is_some() {
            covered += 1;
        } else if inherits {
            inherited += 1;
        } else {
            excluded += 1;
        }
        coverage.push(
            &batch_dir,
            serde_json::json!({
                "artifact": artifact_ordinal,
                "exclusion": exclusion,
                "inherited": inherits,
                "language": language,
                "relativePath": path,
            }),
        )?;
    }
    if source_documents == 0 || covered + excluded + inherited == 0 {
        bail!("{PRODUCER_OUTPUT_INVALID}: no documents for the producer language");
    }
    let extensions = compose_expansions(spec, &artifact, &captured_hashes)?;
    sources.flush(&batch_dir)?;
    coverage.flush(&batch_dir)?;

    let mut pages = sources.entries;
    pages.extend(coverage.entries);
    let page_bytes = pages.iter().map(|page| page.byte_length).sum();
    let descriptor = Descriptor {
        format_version: FORMAT_VERSION,
        trust_origin: spec.pin.trust_origin.to_owned(),
        profile_id: spec.pin.profile_id.clone(),
        decoder_version: DECODER_VERSION.to_owned(),
        producer: DescriptorProducer {
            name: spec.pin.name.clone(),
            version: producer_version,
            identity_kind: spec.pin.identity_kind,
            executable_hash: spec.pin.executable_hash.clone(),
            position_encoding: spec.pin.position_encoding,
            languages: spec.pin.languages.clone(),
        },
        source_set: DescriptorSourceSet {
            id: header.source_set.id.clone(),
            root_id: header.source_set.root_id.clone(),
            languages: header.source_set.languages.clone(),
            dependencies: header.source_set.dependencies.clone(),
        },
        source_revision: header.revision.id.clone(),
        source_manifest_hash: hasher.finish(),
        components: DescriptorComponents {
            toolchain_hash: header.revision.toolchain_hash.clone(),
            config_hash: header.revision.config_hash.clone(),
            dependency_hash: header.revision.dependency_hash.clone(),
        },
        metadata: DescriptorMetadata {
            protocol_version: 0,
            project_root,
            text_document_encoding: 1,
        },
        completion: if excluded == 0 {
            scip_raw::Completion::Complete
        } else {
            scip_raw::Completion::Partial
        },
        totals: Totals {
            source_documents,
            covered_documents: covered,
            excluded_documents: excluded,
            inherited_documents: inherited,
            page_bytes,
            artifact_bytes: artifact.len() as u64,
        },
        pages,
        artifacts: vec![ArtifactEntry {
            ordinal: 0,
            relative_path: artifact_path.to_owned(),
            byte_length: artifact.len() as u64,
            sha256: artifact_sha256,
            languages: artifact_languages,
        }],
        generation: Some(generation.clone()),
        delta: spec.delta.as_ref().map(|delta| delta.base.clone()),
        extensions,
    };
    let bytes = serde_json::to_vec(&descriptor)?;
    let path = batch_dir.join("descriptor.json");
    write_new(&path, &bytes)?;
    Ok(WrittenBatch {
        descriptor: path,
        descriptor_sha256: scip_raw::sha(&bytes),
        source_revision: descriptor.source_revision,
        build_output_omitted,
    })
}

/// The expansion sidecar of the batch's whole artifact (#1690 B1a), written beside its snapshot,
/// and the descriptor's extension entry for it; `None` for a batch with no part that has one.
///
/// One entry per artifact document, in the artifact's order, each naming its part: the
/// producer's own `resident` entries (the sidecar a resident use validated and handed off,
/// `spec.expansions`), the nested roots' `resident` and `cache` entries, and a record-free `bare`
/// entry for every other document: a part with no sidecar (a one-shot root, a cache hit stored
/// without one, or the producer when it ran its batch command). A document of the producer's
/// own resident part never becomes `bare`. A batch with no such part writes no sidecar, unless
/// it is a delta on a base that has one: its documents are then all `bare`.
fn compose_expansions(
    spec: &BatchSpec<'_>,
    artifact: &[u8],
    captured_hashes: &std::collections::BTreeMap<String, String>,
) -> Result<Option<Vec<ExtensionEntry>>> {
    use crate::expansions::{Budget, Entry, Failure, Part, charge_of};
    use std::borrow::Cow;
    // Only a validated resident handoff makes the root's entries `resident`; nothing on disk
    // does (B1a).
    let (root, mut budget) = match spec.expansions {
        Some(expansions) => (
            expansions
                .root
                .filter(|_| !spec.nested.is_some_and(|nested| nested.alone))
                .map(|validated| validated.bytes()),
            expansions.budget,
        ),
        None => (None, Budget::of(&BatchLimits::PRODUCTION)),
    };
    let nested = spec
        .nested
        .map(|nested| &nested.expansions[..])
        .unwrap_or_default();
    let delta_on_expansions = spec
        .delta
        .as_ref()
        .is_some_and(|delta| delta.base_expansions);
    if root.is_none() && nested.is_empty() && !delta_on_expansions {
        return Ok(None);
    }
    let over = |failure: Failure| match failure {
        Failure::Limit(limit) => anyhow::anyhow!("limit_exceeded: {limit}"),
        other => invalid(&format!("expansions: {other}")),
    };
    let owned = spec.nested.map(|nested| &nested.owned);
    // The root's entries are decoded once, under a reservation of their live memory (B2); the
    // nested parts' are the kept entries, borrowed, never copied.
    let mut root_entries = std::collections::BTreeMap::new();
    if let Some(root) = root {
        budget.reserve(charge_of(root).memory).map_err(over)?;
        for mut entry in crate::expansions::parse(root)?.documents {
            if owned.is_some_and(|owned| owned.contains(&entry.path)) {
                continue;
            }
            entry.source = Some(Part::Resident);
            root_entries.insert(entry.path.clone(), entry);
        }
    }
    let nested: std::collections::BTreeMap<&str, &Entry> = nested
        .iter()
        .map(|entry| (entry.path.as_str(), entry))
        .collect();
    let documents = crate::expansions::artifact_documents(artifact)?;
    let entry_of = |path: &str| -> Result<Cow<'_, Entry>> {
        if let Some(entry) = nested.get(path) {
            return Ok(Cow::Borrowed(*entry));
        }
        if let Some(entry) = root_entries.get(path) {
            return Ok(Cow::Borrowed(entry));
        }
        let in_nested = owned.is_some_and(|owned| owned.contains(path));
        ensure!(
            root.is_none() || in_nested,
            invalid("expansions: a resident document without its entry")
        );
        let sha256 = captured_hashes
            .get(path)
            .ok_or_else(|| invalid("expansions: document outside the capture"))?;
        Ok(Cow::Owned(Entry::bare(path, sha256)))
    };
    // The output is measured first, entry by entry, then reserved and written once at its exact
    // size, as `expansions::encode` would write it.
    const HEAD: &[u8] = b"{\"v\":1,\"documents\":[";
    const TAIL: &[u8] = b"]}";
    struct Count(u64);
    impl Write for Count {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0 += bytes.len() as u64;
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut count = Count((HEAD.len() + TAIL.len()) as u64);
    for (at, (path, _)) in documents.iter().enumerate() {
        count.0 += u64::from(at > 0);
        serde_json::to_writer(&mut count, &*entry_of(path)?)?;
    }
    let length = count.0;
    ensure!(
        length <= BatchLimits::PRODUCTION.extension_bytes,
        "limit_exceeded: extension bytes"
    );
    budget.reserve(length).map_err(over)?;
    let mut bytes = Vec::with_capacity(usize::try_from(length)?);
    bytes.extend_from_slice(HEAD);
    for (at, (path, _)) in documents.iter().enumerate() {
        if at > 0 {
            bytes.push(b',');
        }
        serde_json::to_writer(&mut bytes, &*entry_of(path)?)?;
    }
    bytes.extend_from_slice(TAIL);
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(spec.dir.join("snapshot"))
        .context("create snapshot")?;
    write_new(&spec.dir.join(SNAPSHOT_EXPANSIONS_PATH), &bytes)?;
    Ok(Some(vec![ExtensionEntry {
        artifact_ordinal: 0,
        kind: crate::expansions::KIND.to_owned(),
        version: crate::expansions::FORMAT,
        relative_path: SNAPSHOT_EXPANSIONS_PATH.to_owned(),
        byte_length: bytes.len() as u64,
        sha256: scip_raw::sha(&bytes),
    }]))
}

/// Copies the owner's artifact into `<dir>/out/index.scip`, hashing while copying. The source
/// is opened without following a symlink and must be a regular file within the artifact limit.
pub fn copy_artifact(source: &Path, dir: &Path) -> Result<(String, u64)> {
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(source)
        .map_err(|error| {
            if error.kind() == std::io::ErrorKind::NotFound {
                anyhow::anyhow!("producer_output_missing: artifact not found")
            } else {
                anyhow::anyhow!("producer_output_invalid: artifact open")
            }
        })?;
    ensure!(
        file.metadata()?.is_file(),
        invalid("artifact is not a regular file")
    );
    let out_dir = dir.join("out");
    fs::DirBuilder::new()
        .mode(0o700)
        .create(&out_dir)
        .with_context(|| format!("create {}", out_dir.display()))?;
    let limit = BatchLimits::PRODUCTION.artifact_bytes;
    let mut out = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(dir.join(ARTIFACT_PATH))?;
    let mut reader = file.take(limit + 1);
    let mut hasher = Sha256::new();
    let mut buffer = vec![0_u8; 1 << 20];
    let mut total = 0_u64;
    loop {
        let read = reader.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        total += read as u64;
        ensure!(total <= limit, "limit_exceeded: artifact bytes");
        hasher.update(&buffer[..read]);
        out.write_all(&buffer[..read])?;
    }
    out.sync_all()?;
    Ok((hex::encode(hasher.finalize()), total))
}
