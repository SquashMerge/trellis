//! SCIP emission, as `rust-analyzer scip` writes it (`crates/rust-analyzer/src/cli/scip.rs` at
//! ra_ap 0.0.346, the pinned toolchain's source). The loop is the CLI's, over the documents
//! `StaticIndex::compute_only` visits; everything below the marker is copied unchanged, because
//! the CLI's helpers are private.

use ide::{
    Analysis, LineCol, LineIndex, Moniker, MonikerDescriptorKind, MonikerIdentifier, MonikerResult,
    StaticIndex, StaticIndexedFile, SymbolInformationKind, TextRange, TokenId, TokenStaticData,
    VendoredLibrariesConfig,
};
use rustc_hash::{FxHashMap, FxHashSet};
use scip::types::{self as scip_types, SymbolInformation};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use vfs::FileId;

/// A full emission's document order, with the non-local symbols each document added.
pub type Order = Vec<(FileId, Vec<String>)>;

/// What one emission produced.
pub struct Emitted {
    /// Every document `compute_only` visited, in its order, with the SCIP document the CLI
    /// would write for it (`None`: no occurrence, so the CLI writes none).
    pub documents: Vec<(FileId, Option<scip_types::Document>)>,
    /// The CLI's external symbols; only a full emission computes them.
    pub external_symbols: Vec<SymbolInformation>,
    /// Per visited document, the non-local symbols it added to the CLI's duplicate set.
    pub added: Vec<(FileId, Vec<String>)>,
}

/// The emission's inputs, owned so that it can run on a worker thread while the main thread
/// stays free to cancel it.
pub struct Job {
    pub analysis: Analysis,
    /// Every workspace file's path relative to the workspace root.
    pub paths: Arc<FxHashMap<FileId, String>>,
    pub workspace_root: vfs::AbsPathBuf,
    /// `None`: every document, as the CLI. `Some`: only these.
    pub only: Option<FxHashSet<FileId>>,
    /// The last full emission's visit order and the symbols each document added: a document
    /// emitted alone starts with the symbols of every earlier one that is not emitted now.
    pub seed: Option<Arc<Order>>,
    pub cancel: Arc<AtomicBool>,
}

/// Raised when the run's cancel flag is seen between documents.
pub struct Cancelled;

/// The CLI's emission loop over `job.only`. Panics with [`Cancelled`] when the cancel flag is
/// raised; rust-analyzer's own cancellation unwinds as well.
pub fn emit(job: &Job) -> Emitted {
    let analysis = &job.analysis;
    let workspace_root = job.workspace_root.clone().into();
    let vendored_libs_config = VendoredLibrariesConfig::Included {
        workspace_root: &workspace_root,
    };
    let si = StaticIndex::compute_only(analysis, vendored_libs_config, job.only.as_ref());
    let base_pos: FxHashMap<FileId, usize> = job
        .seed
        .as_deref()
        .map(|seed| {
            seed.iter()
                .enumerate()
                .map(|(at, (file, _))| (*file, at))
                .collect()
        })
        .unwrap_or_default();

    let mut documents = Vec::new();
    let mut added = Vec::new();
    let mut token_ids_referenced: FxHashSet<TokenId> = FxHashSet::default();
    let mut token_ids_emitted: FxHashSet<TokenId> = FxHashSet::default();
    let mut file_ids_emitted: FxHashSet<FileId> = FxHashSet::default();
    let mut nonlocal_symbols_emitted: FxHashSet<String> = FxHashSet::default();
    let mut symbol_generator = SymbolGenerator::default();

    for StaticIndexedFile {
        file_id, tokens, ..
    } in si.files
    {
        if job.cancel.load(Ordering::SeqCst) {
            std::panic::resume_unwind(Box::new(Cancelled));
        }
        symbol_generator.clear_document_local_state();
        if let (Some(seed), Some(only), Some(&pos)) = (
            job.seed.as_deref(),
            job.only.as_ref(),
            base_pos.get(&file_id),
        ) {
            for (file, symbols) in &seed[..pos] {
                if !only.contains(file) {
                    nonlocal_symbols_emitted.extend(symbols.iter().cloned());
                }
            }
        }
        let mut document_added = Vec::new();
        let Some(relative_path) = job.paths.get(&file_id).cloned() else {
            continue;
        };
        let line_index = analysis
            .file_line_index(file_id)
            .unwrap_or_else(|cancelled| std::panic::resume_unwind(Box::new(cancelled)));

        let mut occurrences = Vec::new();
        let mut symbols = Vec::new();
        for (text_range, id) in tokens.into_iter() {
            let token = si.tokens.get(id).unwrap();
            let Some(TokenSymbols {
                symbol,
                enclosing_symbol,
                is_inherent_impl,
            }) = symbol_generator.token_symbols(id, token)
            else {
                continue;
            };
            let is_defined_in_this_document = match token.definition {
                Some(def) => def.file_id == file_id,
                _ => false,
            };
            if is_defined_in_this_document {
                if token_ids_emitted.insert(id) {
                    // The CLI's `record_error_if_symbol_already_used`: a duplicate is kept,
                    // except for an inherent impl's.
                    let is_local = symbol.starts_with("local ");
                    let should_emit =
                        if !is_local && !nonlocal_symbols_emitted.insert(symbol.clone()) {
                            !is_inherent_impl
                        } else {
                            if !is_local {
                                document_added.push(symbol.clone());
                            }
                            true
                        };
                    if should_emit {
                        symbols.push(compute_symbol_info(symbol.clone(), enclosing_symbol, token));
                    }
                }
            } else {
                token_ids_referenced.insert(id);
            }
            let is_definition = match token.definition {
                Some(def) => def.file_id == file_id && def.range == text_range,
                _ => false,
            };
            let mut symbol_roles = Default::default();
            if is_definition {
                symbol_roles |= scip_types::SymbolRole::Definition as i32;
            }
            let enclosing_range = match token.definition_body {
                Some(def_body) if def_body.file_id == file_id => {
                    text_range_to_scip_range(&line_index, def_body.range)
                }
                _ => Vec::new(),
            };
            occurrences.push(scip_types::Occurrence {
                range: text_range_to_scip_range(&line_index, text_range),
                symbol,
                symbol_roles,
                override_documentation: Vec::new(),
                syntax_kind: Default::default(),
                diagnostics: Vec::new(),
                special_fields: Default::default(),
                enclosing_range,
            });
        }
        added.push((file_id, document_added));
        if occurrences.is_empty() {
            documents.push((file_id, None));
            continue;
        }
        let position_encoding =
            scip_types::PositionEncoding::UTF8CodeUnitOffsetFromLineStart.into();
        documents.push((
            file_id,
            Some(scip_types::Document {
                relative_path,
                language: "rust".to_owned(),
                occurrences,
                symbols,
                text: String::new(),
                position_encoding,
                special_fields: Default::default(),
            }),
        ));
        assert!(
            file_ids_emitted.insert(file_id),
            "Invariant violation: file emitted multiple times."
        );
    }

    let mut external_symbols = Vec::new();
    if job.only.is_none() {
        for id in token_ids_referenced.difference(&token_ids_emitted) {
            let id = *id;
            let token = si.tokens.get(id).unwrap();
            let Some(definition) = token.definition else {
                continue;
            };
            let file_id = definition.file_id;
            if !job.paths.contains_key(&file_id) || file_ids_emitted.contains(&file_id) {
                continue;
            }
            let TokenSymbols {
                symbol,
                enclosing_symbol,
                ..
            } = symbol_generator
                .token_symbols(id, token)
                .expect("To have been referenced, the symbol must be in the cache.");
            nonlocal_symbols_emitted.insert(symbol.clone());
            external_symbols.push(compute_symbol_info(symbol, enclosing_symbol, token));
        }
    }
    Emitted {
        documents,
        external_symbols,
        added,
    }
}

/// The CLI's metadata, with the tool version the toolchain's rust-analyzer reports and the
/// project root the request names.
pub fn metadata(project_root: &str) -> scip_types::Metadata {
    scip_types::Metadata {
        version: scip_types::ProtocolVersion::UnspecifiedProtocolVersion.into(),
        tool_info: Some(scip_types::ToolInfo {
            name: "rust-analyzer".to_owned(),
            version: crate::rust_analyzer_version().to_owned(),
            arguments: vec![],
            special_fields: Default::default(),
        })
        .into(),
        project_root: project_root.to_owned(),
        text_document_encoding: scip_types::TextEncoding::UTF8.into(),
        special_fields: Default::default(),
    }
}

// ---- Below: copied unchanged from crates/rust-analyzer/src/cli/scip.rs (ra_ap 0.0.346). ----

fn compute_symbol_info(
    symbol: String,
    enclosing_symbol: Option<String>,
    token: &TokenStaticData,
) -> SymbolInformation {
    let documentation = match &token.documentation {
        Some(doc) => vec![doc.as_str().to_owned()],
        None => vec![],
    };

    let position_encoding = scip_types::PositionEncoding::UTF8CodeUnitOffsetFromLineStart.into();
    let signature_documentation = token.signature.clone().map(|text| scip_types::Document {
        relative_path: "".to_owned(),
        language: "rust".to_owned(),
        text,
        position_encoding,
        ..Default::default()
    });
    scip_types::SymbolInformation {
        symbol,
        documentation,
        relationships: Vec::new(),
        special_fields: Default::default(),
        kind: symbol_kind(token.kind).into(),
        display_name: token.display_name.clone().unwrap_or_default(),
        signature_documentation: signature_documentation.into(),
        enclosing_symbol: enclosing_symbol.unwrap_or_default(),
    }
}

pub(crate) fn text_range_to_scip_range(line_index: &LineIndex, range: TextRange) -> Vec<i32> {
    let LineCol {
        line: start_line,
        col: start_col,
    } = line_index.line_col(range.start());
    let LineCol {
        line: end_line,
        col: end_col,
    } = line_index.line_col(range.end());

    if start_line == end_line {
        vec![start_line as i32, start_col as i32, end_col as i32]
    } else {
        vec![
            start_line as i32,
            start_col as i32,
            end_line as i32,
            end_col as i32,
        ]
    }
}

fn new_descriptor_str(
    name: &str,
    suffix: scip_types::descriptor::Suffix,
) -> scip_types::Descriptor {
    scip_types::Descriptor {
        name: name.to_owned(),
        disambiguator: "".to_owned(),
        suffix: suffix.into(),
        special_fields: Default::default(),
    }
}

fn symbol_kind(kind: SymbolInformationKind) -> scip_types::symbol_information::Kind {
    use scip_types::symbol_information::Kind as ScipKind;
    match kind {
        SymbolInformationKind::AssociatedType => ScipKind::AssociatedType,
        SymbolInformationKind::Attribute => ScipKind::Attribute,
        SymbolInformationKind::Constant => ScipKind::Constant,
        SymbolInformationKind::Enum => ScipKind::Enum,
        SymbolInformationKind::EnumMember => ScipKind::EnumMember,
        SymbolInformationKind::Field => ScipKind::Field,
        SymbolInformationKind::Function => ScipKind::Function,
        SymbolInformationKind::Macro => ScipKind::Macro,
        SymbolInformationKind::Method => ScipKind::Method,
        SymbolInformationKind::Module => ScipKind::Module,
        SymbolInformationKind::Parameter => ScipKind::Parameter,
        SymbolInformationKind::SelfParameter => ScipKind::SelfParameter,
        SymbolInformationKind::StaticMethod => ScipKind::StaticMethod,
        SymbolInformationKind::StaticVariable => ScipKind::StaticVariable,
        SymbolInformationKind::Struct => ScipKind::Struct,
        SymbolInformationKind::Trait => ScipKind::Trait,
        SymbolInformationKind::TraitMethod => ScipKind::TraitMethod,
        SymbolInformationKind::Type => ScipKind::Type,
        SymbolInformationKind::TypeAlias => ScipKind::TypeAlias,
        SymbolInformationKind::TypeParameter => ScipKind::TypeParameter,
        SymbolInformationKind::Union => ScipKind::Union,
        SymbolInformationKind::Variable => ScipKind::Variable,
    }
}

#[derive(Clone)]
struct TokenSymbols {
    symbol: String,
    /// Definition that contains this one. Only set when `symbol` is local.
    enclosing_symbol: Option<String>,
    /// True if this symbol is for an inherent impl. This is used to only emit `SymbolInformation`
    /// for a struct's first inherent impl, since their symbol names are not disambiguated.
    is_inherent_impl: bool,
}

#[derive(Default)]
struct SymbolGenerator {
    token_to_symbols: FxHashMap<TokenId, Option<TokenSymbols>>,
    local_count: usize,
}

impl SymbolGenerator {
    fn clear_document_local_state(&mut self) {
        self.local_count = 0;
    }

    fn token_symbols(&mut self, id: TokenId, token: &TokenStaticData) -> Option<TokenSymbols> {
        let mut local_count = self.local_count;
        let token_symbols = self
            .token_to_symbols
            .entry(id)
            .or_insert_with(|| {
                Some(match token.moniker.as_ref()? {
                    MonikerResult::Moniker(moniker) => TokenSymbols {
                        symbol: scip::symbol::format_symbol(moniker_to_symbol(moniker)),
                        enclosing_symbol: None,
                        is_inherent_impl: match &moniker.identifier.description[..] {
                            // inherent impls are represented as impl#[SelfType]
                            [.., descriptor, _] => {
                                descriptor.desc == MonikerDescriptorKind::Type
                                    && descriptor.name == "impl"
                            }
                            _ => false,
                        },
                    },
                    MonikerResult::Local { enclosing_moniker } => {
                        let local_symbol = scip::types::Symbol::new_local(local_count);
                        local_count += 1;
                        TokenSymbols {
                            symbol: scip::symbol::format_symbol(local_symbol),
                            enclosing_symbol: enclosing_moniker
                                .as_ref()
                                .map(moniker_to_symbol)
                                .map(scip::symbol::format_symbol),
                            is_inherent_impl: false,
                        }
                    }
                })
            })
            .clone();
        self.local_count = local_count;
        token_symbols
    }
}

pub(crate) fn moniker_to_symbol(moniker: &Moniker) -> scip_types::Symbol {
    scip_types::Symbol {
        scheme: "rust-analyzer".into(),
        package: Some(scip_types::Package {
            manager: "cargo".to_owned(),
            name: moniker.package_information.name.clone(),
            version: moniker
                .package_information
                .version
                .clone()
                .unwrap_or_else(|| ".".to_owned()),
            special_fields: Default::default(),
        })
        .into(),
        descriptors: moniker_descriptors(&moniker.identifier),
        special_fields: Default::default(),
    }
}

fn moniker_descriptors(identifier: &MonikerIdentifier) -> Vec<scip_types::Descriptor> {
    use scip_types::descriptor::Suffix::*;
    identifier
        .description
        .iter()
        .map(|desc| {
            new_descriptor_str(
                &desc.name,
                match desc.desc {
                    MonikerDescriptorKind::Namespace => Namespace,
                    MonikerDescriptorKind::Type => Type,
                    MonikerDescriptorKind::Term => Term,
                    MonikerDescriptorKind::Method => Method,
                    MonikerDescriptorKind::TypeParameter => TypeParameter,
                    MonikerDescriptorKind::Parameter => Parameter,
                    MonikerDescriptorKind::Macro => Macro,
                    MonikerDescriptorKind::Meta => Meta,
                },
            )
        })
        .collect()
}
