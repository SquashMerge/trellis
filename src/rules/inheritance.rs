//! Proof of Rust impl self types, and the inheritance exemption of `within` access rules
//! (#1266): every call site is judged, exempt or unproven.
use super::{parse_bases, visit_typed};
use crate::native_evidence::Declaration;
use crate::references::{
    CallClass, CallClassifier, CallFact, DocumentInput, SemanticOutcome, Snapshot,
    parallel_check::RequestCheck, work::Work,
};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

/// A type: its document's index in the snapshot and its declaration's index there.
pub(crate) type TypeId = (u32, u32);
/// A byte range of a syntax leaf.
type Leaf = (usize, usize);

/// Who owns a declaration: the innermost type (or for Rust, impl) that is it or encloses it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Owner {
    /// No type: a free function, a module-level item.
    Free,
    Type(TypeId),
    /// A Rust impl whose self type is not proved.
    Unknown,
}

/// The owners of one document's declarations, by index and by syntax ID.
struct DocumentOwners {
    rust: bool,
    owners: Vec<Owner>,
    by_sid: BTreeMap<String, u32>,
}

/// A type's supertype closure, the type itself included, and whether every type in it has
/// complete evidence.
struct Closure {
    members: BTreeSet<TypeId>,
    complete: bool,
}

/// Classifies call sites for `within` access rules, built once from a snapshot.
pub(crate) struct CallOracle {
    /// Each document's owners, by language and path.
    documents: BTreeMap<String, BTreeMap<String, DocumentOwners>>,
    /// Each type with a direct supertype, by its closure.
    closures: BTreeMap<TypeId, Closure>,
    /// The types whose own evidence is complete: a usable producer for their document, and
    /// every native base matched.
    complete: BTreeSet<TypeId>,
    /// Rust traits that some impl implements for a type that is not proved, such as a
    /// blanket `impl<T> Trait for T`: any type may inherit their members.
    open_traits: BTreeSet<TypeId>,
    /// A Rust impl whose trait and self type are both unproved: any Rust type may inherit
    /// any trait's members.
    rust_open: bool,
}

impl CallClassifier for CallOracle {
    fn classify(&self, (language, path): (&str, &str), fact: &CallFact) -> CallClass {
        let Some(source) = self.document(language, path) else {
            return CallClass::Unproven;
        };
        let Some(caller) = fact
            .owner
            .and_then(|index| source.owners.get(index as usize).copied())
        else {
            return CallClass::Unproven;
        };
        // An anonymous Java class body has supertypes no declaration records.
        let caller = if fact.anonymous && caller != Owner::Free {
            Owner::Unknown
        } else {
            caller
        };
        if caller == Owner::Free {
            return CallClass::Judged;
        }
        let target = fact.target.as_ref().and_then(|(key, sid)| {
            let document = self.document(&key.language, &key.path)?;
            let index = *document.by_sid.get(sid.as_ref())?;
            document.owners.get(index as usize).copied()
        });
        let (Owner::Type(caller), Some(Owner::Type(target))) = (caller, target) else {
            return if target == Some(Owner::Free) {
                CallClass::Judged
            } else {
                CallClass::Unproven
            };
        };
        let (members, complete) = match self.closures.get(&caller) {
            Some(closure) => (Some(&closure.members), closure.complete),
            None => (None, self.complete.contains(&caller)),
        };
        if target == caller || members.is_some_and(|members| members.contains(&target)) {
            return CallClass::Inherited;
        }
        let open = source.rust && (self.rust_open || self.open_traits.contains(&target));
        if complete && !open {
            CallClass::Judged
        } else {
            CallClass::Unproven
        }
    }
}

impl CallOracle {
    fn document(&self, language: &str, path: &str) -> Option<&DocumentOwners> {
        self.documents.get(language)?.get(path)
    }

    /// Every field, for comparing two results (#1301).
    pub(crate) fn canonical(&self) -> Value {
        let Self {
            documents,
            closures,
            complete,
            open_traits,
            rust_open,
        } = self;
        json!({
            "documents": documents.iter().flat_map(|(language, paths)| {
                paths.iter().map(move |(path, document)| {
                    json!([language, path, document.rust, document.owners.iter().map(|owner| match owner {
                        Owner::Free => json!(null),
                        Owner::Type(id) => json!(id),
                        Owner::Unknown => json!("unknown"),
                    }).collect::<Vec<_>>()])
                })
            }).collect::<Vec<_>>(),
            "closures": closures.iter().map(|(id, closure)| {
                json!([id, closure.members, closure.complete])
            }).collect::<Vec<_>>(),
            "complete": complete,
            "openTraits": open_traits,
            "rustOpen": rust_open,
        })
    }
}

/// The self type of a Rust impl, as its syntax spells it.
#[derive(Debug)]
enum SelfType {
    /// The name leaf of a path or generic type, and the shape of its arguments.
    Leaf(Leaf, Arguments),
    /// A primitive: no checkout type.
    Primitive,
    /// A type parameter of the impl, or a shape whose type is not one name.
    Open,
}

/// The type arguments of a Rust impl's self type, which decide with the type's own generic
/// parameters whether the impl applies to every instantiation of the type.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Arguments {
    /// None written: `impl T for X`. Every `X` only when X has no generic parameters, so
    /// not for `struct X<T = u8>`.
    Bare,
    /// This many distinct, unbounded parameters of the impl, with no where clause:
    /// `impl<A> T for X<A>`. Every `X` only when X has exactly this many parameters.
    Parameters(usize),
    /// Anything else: `X<u8>`, a bounded parameter, a where clause.
    Specific,
}

/// What a document's syntax says about its types' bases.
enum Headers {
    /// Not parsed: no type, or no usable producer evidence to match against.
    None,
    /// The native base count of each type, `None` when its syntax is unknown.
    Bases(BTreeMap<u32, Option<usize>>),
    Rust(RustHeaders),
}

pub(crate) struct ImplHeader {
    pub(crate) declaration: u32,
    self_type: SelfType,
    /// `None` for an inherent impl; `Some(None)` for a trait with no usable name leaf.
    trait_leaf: Option<Option<Leaf>>,
}

impl ImplHeader {
    pub(crate) fn is_inherent(&self) -> bool {
        self.trait_leaf.is_none()
    }
}

pub(crate) struct RustHeaders {
    pub(crate) impls: Vec<ImplHeader>,
    /// Each Rust trait's bound name leaves (`None` when the syntax is unknown).
    pub(crate) traits: Vec<(u32, Option<Vec<Option<Leaf>>>)>,
    /// Each type's number of generic parameters, when its syntax is known.
    pub(crate) parameters: Vec<(u32, usize)>,
    /// The requested associated item's direct syntax ranges by trait or impl.
    pub(crate) members: BTreeMap<u32, Vec<Leaf>>,
}

/// Selected producer evidence that is current: not absent, and not a historical projection.
pub(crate) fn usable(doc: &DocumentInput) -> bool {
    doc.semantic.producer_id.is_some() && doc.semantic.projection.is_none()
}

/// The name leaf of a Rust type path: `a::B<T>` is `B`.
fn name_leaf(node: tree_sitter::Node<'_>) -> Option<Leaf> {
    match node.kind() {
        "type_identifier" => Some((node.start_byte(), node.end_byte())),
        "scoped_type_identifier" => node.child_by_field_name("name").and_then(name_leaf),
        "generic_type" | "higher_ranked_trait_bound" => {
            node.child_by_field_name("type").and_then(name_leaf)
        }
        _ => None,
    }
}

/// The names of a Rust impl's type parameters.
fn type_parameters<'s>(impl_node: tree_sitter::Node<'_>, source: &'s str) -> BTreeSet<&'s str> {
    let mut names = BTreeSet::new();
    let Some(parameters) = impl_node.child_by_field_name("type_parameters") else {
        return names;
    };
    let mut cursor = parameters.walk();
    for parameter in parameters.named_children(&mut cursor) {
        let name = match parameter.kind() {
            "type_identifier" => Some(parameter),
            "constrained_type_parameter" => parameter.child_by_field_name("left"),
            "optional_type_parameter" => parameter.child_by_field_name("name"),
            "type_parameter" => parameter.child_by_field_name("name"),
            _ => None,
        };
        if let Some(text) = name.and_then(|name| source.get(name.byte_range())) {
            names.insert(text);
        }
    }
    names
}

fn self_type(
    impl_node: tree_sitter::Node<'_>,
    source: &str,
    anonymous_lifetimes: bool,
) -> SelfType {
    let Some(node) = impl_node.child_by_field_name("type") else {
        return SelfType::Open;
    };
    if node.kind() == "primitive_type" {
        return SelfType::Primitive;
    }
    if node.kind() == "type_identifier"
        && source
            .get(node.byte_range())
            .is_some_and(|name| type_parameters(impl_node, source).contains(name))
    {
        return SelfType::Open;
    }
    name_leaf(node).map_or(SelfType::Open, |leaf| {
        SelfType::Leaf(
            leaf,
            arguments(impl_node, node, source, anonymous_lifetimes),
        )
    })
}

/// The arguments of an impl's self type `node`.
fn arguments(
    impl_node: tree_sitter::Node<'_>,
    node: tree_sitter::Node<'_>,
    source: &str,
    anonymous_lifetimes: bool,
) -> Arguments {
    let mut cursor = impl_node.walk();
    if impl_node
        .named_children(&mut cursor)
        .any(|child| child.kind() == "where_clause")
    {
        return Arguments::Specific;
    }
    let arguments = match node.kind() {
        "type_identifier" | "scoped_type_identifier" => return Arguments::Bare,
        "generic_type" => match node.child_by_field_name("type_arguments") {
            Some(arguments) => arguments,
            None => return Arguments::Bare,
        },
        _ => return Arguments::Specific,
    };
    // The impl's parameters with no bound: type names and lifetimes.
    let mut free = BTreeSet::new();
    if let Some(parameters) = impl_node.child_by_field_name("type_parameters") {
        let mut cursor = parameters.walk();
        for parameter in parameters.named_children(&mut cursor) {
            let name = match parameter.kind() {
                "type_identifier" | "lifetime" => Some(parameter),
                "type_parameter" | "lifetime_parameter"
                    if parameter.child_by_field_name("bounds").is_none() =>
                {
                    parameter
                        .child_by_field_name("name")
                        .or_else(|| parameter.named_child(0))
                }
                _ => None,
            };
            if let Some(text) = name.and_then(|name| source.get(name.byte_range())) {
                free.insert(text);
            }
        }
    }
    let mut seen = BTreeSet::new();
    let mut cursor = arguments.walk();
    let mut anonymous = 0;
    let all_free = arguments.named_children(&mut cursor).all(|argument| {
        let name = source.get(argument.byte_range());
        if anonymous_lifetimes && argument.kind() == "lifetime" && name == Some("'_") {
            // Each placeholder is a separate anonymous lifetime, as in
            // `impl Enrichment<'_, '_>`. Rules retain their existing named-parameter test.
            anonymous += 1;
            return true;
        }
        matches!(argument.kind(), "type_identifier" | "lifetime")
            && name.is_some_and(|name| free.contains(name) && seen.insert(name))
    });
    if all_free {
        Arguments::Parameters(seen.len() + anonymous)
    } else {
        Arguments::Specific
    }
}

/// The number of generic parameters a Rust type declares: types (defaulted or not),
/// lifetimes and consts.
fn generic_parameters(node: tree_sitter::Node<'_>) -> usize {
    node.child_by_field_name("type_parameters")
        .map_or(0, |parameters| parameters.named_child_count())
}

fn headers(
    doc: &DocumentInput,
    check: &mut (impl FnMut() -> Result<()> + Send),
) -> Result<Headers> {
    let rust = doc.key.language == "rust";
    if !usable(doc)
        || !doc
            .declarations
            .iter()
            .any(|d| d.kind == "type" || (rust && d.kind == "implementation"))
    {
        return Ok(Headers::None);
    }
    let index: BTreeMap<&str, u32> = doc
        .declarations
        .iter()
        .enumerate()
        .filter_map(|(i, d)| Some((d.syntax_id.as_str(), u32::try_from(i).ok()?)))
        .collect();
    if !rust {
        let bases = parse_bases(doc, check)?;
        let mut counts = BTreeMap::new();
        for d in doc.declarations.iter().filter(|d| d.kind == "type") {
            let base = &bases[&d.syntax_id];
            let count = match (&base.extends, &base.implements) {
                (Some(extends), Some(implements)) => Some(extends.len() + implements.len()),
                (Some(extends), None)
                    if doc.key.language != "java" && doc.key.language != "typescript" =>
                {
                    Some(extends.len())
                }
                _ => None,
            };
            if let Some(&i) = index.get(d.syntax_id.as_str()) {
                counts.insert(i, count);
            }
        }
        return Ok(Headers::Bases(counts));
    }
    Ok(Headers::Rust(rust_headers(doc, &index, None, check)?))
}

/// Match measured Rust declarations to their bounded syntax. Rules use nominal types;
/// Explore also admits actual type aliases (but not `use ... as ...` bindings).
pub(crate) fn rust_headers(
    doc: &DocumentInput,
    index: &BTreeMap<&str, u32>,
    member_name: Option<&str>,
    check: &mut (impl FnMut() -> Result<()> + Send),
) -> Result<RustHeaders> {
    let mut impls = Vec::new();
    let mut traits = Vec::new();
    let mut parameters = Vec::new();
    let mut members = BTreeMap::new();
    visit_typed(
        doc,
        member_name.is_some(),
        check,
        &mut |d: &Declaration, node, source| {
            let Some(&i) = index.get(d.syntax_id.as_str()) else {
                return Ok(());
            };
            if let Some(node) = node
                && (d.kind == "type" || (member_name.is_some() && node.kind() == "type_item"))
            {
                parameters.push((i, generic_parameters(node)));
            }
            if let Some((node, name)) = node.zip(member_name)
                && matches!(node.kind(), "trait_item" | "impl_item")
                && let Some(body) = node.child_by_field_name("body")
            {
                let mut cursor = body.walk();
                let found: Vec<_> = body
                    .named_children(&mut cursor)
                    .filter(|member| {
                        matches!(
                            member.kind(),
                            "function_item"
                                | "function_signature_item"
                                | "const_item"
                                | "type_item"
                                | "associated_type"
                        ) && member
                            .child_by_field_name("name")
                            .is_some_and(|leaf| source.get(leaf.byte_range()) == Some(name))
                    })
                    .map(|member| (member.start_byte(), member.end_byte()))
                    .collect();
                if !found.is_empty() {
                    members.insert(i, found);
                }
            }
            match (d.kind.as_str(), node) {
                ("implementation", Some(node)) => impls.push(ImplHeader {
                    declaration: i,
                    self_type: self_type(node, source, member_name.is_some()),
                    trait_leaf: node.child_by_field_name("trait").map(name_leaf),
                }),
                ("implementation", None) => impls.push(ImplHeader {
                    declaration: i,
                    self_type: SelfType::Open,
                    trait_leaf: Some(None),
                }),
                ("type", Some(node)) if node.kind() == "trait_item" => {
                    traits.push((i, Some(trait_bounds(node, source))));
                }
                // A Rust type whose syntax is unknown may be a trait with unknown bounds.
                ("type", None) => traits.push((i, None)),
                _ => {}
            }
            Ok(())
        },
    )?;
    Ok(RustHeaders {
        impls,
        traits,
        parameters,
        members,
    })
}

/// The name leaves of a Rust trait's supertraits: its `bounds`, and the bounds of each
/// `where Self: ...` predicate. A `None` is a supertrait whose name this read cannot find: a
/// bound of an unsupported shape, or a where predicate on a type that only mentions `Self`
/// (such as `&'a Self` or `Box<Self>`), which leaves the trait incomplete.
fn trait_bounds(node: tree_sitter::Node<'_>, source: &str) -> Vec<Option<Leaf>> {
    fn add(leaves: &mut Vec<Option<Leaf>>, list: tree_sitter::Node<'_>) {
        let mut cursor = list.walk();
        for bound in list.named_children(&mut cursor) {
            if matches!(bound.kind(), "lifetime" | "removed_trait_bound") {
                continue;
            }
            leaves.push(name_leaf(bound));
        }
    }
    let mut leaves = Vec::new();
    if let Some(list) = node.child_by_field_name("bounds") {
        add(&mut leaves, list);
    }
    let mut cursor = node.walk();
    for clause in node
        .named_children(&mut cursor)
        .filter(|child| child.kind() == "where_clause")
    {
        let mut predicates = clause.walk();
        for predicate in clause.named_children(&mut predicates) {
            let left = predicate
                .child_by_field_name("left")
                .and_then(|left| source.get(left.byte_range()));
            match (left, predicate.child_by_field_name("bounds")) {
                (Some("Self"), Some(list)) => add(&mut leaves, list),
                // A predicate on another parameter bounds no supertrait.
                (Some(left), _) if !left.contains("Self") => {}
                _ => leaves.push(None),
            }
        }
    }
    leaves
}

/// A resolved Rust header leaf.
enum Resolved {
    Type(TypeId),
    External,
    Missing,
}

/// Type-role bindings by exact leaf range. Conflicting outcomes prove neither target.
pub(crate) struct TypeBindings<'a>(BTreeMap<Leaf, Option<&'a SemanticOutcome>>);

impl<'a> TypeBindings<'a> {
    pub(crate) fn new(doc: &'a DocumentInput) -> Self {
        let mut leaves: BTreeMap<Leaf, Option<&SemanticOutcome>> = BTreeMap::new();
        for anchor in doc.semantic.anchors.iter().filter(|a| a.type_role) {
            let leaf = (anchor.range.start, anchor.range.end);
            leaves
                .entry(leaf)
                .and_modify(|seen| {
                    if seen.is_some_and(|seen| !same_outcome(seen, &anchor.outcome)) {
                        *seen = None;
                    }
                })
                .or_insert(Some(&anchor.outcome));
        }
        Self(leaves)
    }

    fn resolve(&self, leaf: Leaf, type_id: &impl Fn(usize, &str) -> Option<TypeId>) -> Resolved {
        match self.0.get(&leaf).copied().flatten() {
            Some(SemanticOutcome::Internal(target, sid)) => {
                type_id(*target, sid).map_or(Resolved::Missing, Resolved::Type)
            }
            Some(SemanticOutcome::External(_)) => Resolved::External,
            _ => Resolved::Missing,
        }
    }

    /// An inherent impl's owner, or no proof. The callers supply the set of eligible type
    /// declarations, including the number of generic parameters proved for each.
    pub(crate) fn impl_self(
        &self,
        header: &ImplHeader,
        type_id: &impl Fn(usize, &str) -> Option<TypeId>,
        parameters: &BTreeMap<TypeId, usize>,
    ) -> Option<TypeId> {
        let (id, applies_to_all) = self.prove_impl_self(header, type_id, parameters);
        id.ok().flatten().filter(|_| applies_to_all)
    }

    /// Rules also need the distinction between an unproved binding, an external self type,
    /// and an impl for only some instantiations (which leaves a type's closure incomplete).
    fn prove_impl_self(
        &self,
        header: &ImplHeader,
        type_id: &impl Fn(usize, &str) -> Option<TypeId>,
        parameters: &BTreeMap<TypeId, usize>,
    ) -> (Result<Option<TypeId>, ()>, bool) {
        let self_id = match header.self_type {
            SelfType::Leaf(leaf, _) => match self.resolve(leaf, type_id) {
                Resolved::Type(t) => Ok(Some(t)),
                Resolved::External => Ok(None),
                Resolved::Missing => Err(()),
            },
            SelfType::Primitive => Ok(None),
            SelfType::Open => Err(()),
        };
        // The impl applies to every instantiation only when its arguments name each of
        // the type's parameters (#1474 review).
        let applies_to_all = match (&header.self_type, self_id) {
            (SelfType::Leaf(_, arguments), Ok(Some(x))) => match (arguments, parameters.get(&x)) {
                (Arguments::Bare, Some(0)) => true,
                (Arguments::Parameters(n), Some(declared)) => n == declared,
                _ => false,
            },
            _ => false,
        };
        (self_id, applies_to_all)
    }
}

/// Builds the oracle from every document of `snapshot`, charging `work`.
pub(super) fn build(
    snapshot: &Snapshot,
    work: &mut Work,
    workers: usize,
    check: &mut (impl FnMut() -> Result<()> + Send),
) -> Result<CallOracle> {
    let documents = &snapshot.documents;
    let mut charge = |n: usize| -> Result<()> {
        ensure!(
            work.charge(n),
            "bounded_work: access rule inheritance budget"
        );
        Ok(())
    };
    // Each document's declarations by syntax ID.
    let mut sids: Vec<BTreeMap<&str, u32>> = Vec::with_capacity(documents.len());
    for doc in documents {
        check()?;
        charge(1 + doc.declarations.len())?;
        sids.push(
            doc.declarations
                .iter()
                .enumerate()
                .filter_map(|(i, d)| Some((d.syntax_id.as_str(), u32::try_from(i).ok()?)))
                .collect(),
        );
    }
    let id = |doc: usize, sid: &str| -> Option<TypeId> {
        Some((u32::try_from(doc).ok()?, *sids.get(doc)?.get(sid)?))
    };
    let is_type = |(doc, decl): TypeId| {
        documents
            .get(doc as usize)
            .and_then(|d| d.declarations.get(decl as usize))
            .is_some_and(|d| d.kind == "type")
    };
    // Syntax of the types, in parallel batches.
    let workers = workers.clamp(1, crate::parallel::MAX_WORKERS);
    let headers = {
        let request = RequestCheck::new(check);
        let outcomes =
            crate::parallel::map_ordered(documents, workers, &request.stopped, |_, doc| {
                headers(doc, &mut request.worker())
            });
        request.result(Ok(()))?;
        let mut all = Vec::with_capacity(outcomes.len());
        for outcome in outcomes {
            all.push(request.result(outcome.context("cancelled: rules worker not started")?)?);
        }
        all
    };
    let mut supers: BTreeMap<TypeId, Vec<TypeId>> = BTreeMap::new();
    let mut complete = BTreeSet::new();
    let mut open_traits = BTreeSet::new();
    let mut rust_open = false;
    // Rust types an impl or bound leaves incomplete, wherever it is.
    let mut incomplete = BTreeSet::new();
    let mut impl_selves: BTreeMap<TypeId, Option<TypeId>> = BTreeMap::new();
    // Every Rust type's number of generic parameters, before any impl is read.
    let mut parameters: BTreeMap<TypeId, usize> = BTreeMap::new();
    for (index, headers) in headers.iter().enumerate() {
        if let Headers::Rust(RustHeaders {
            parameters: declared,
            ..
        }) = headers
        {
            let doc_id = u32::try_from(index).context("bounded_work: access rule documents")?;
            parameters.extend(
                declared
                    .iter()
                    .map(|&(decl, count)| ((doc_id, decl), count)),
            );
        }
    }
    for (index, (doc, headers)) in documents.iter().zip(&headers).enumerate() {
        check()?;
        let doc_id = u32::try_from(index).context("bounded_work: access rule documents")?;
        let rust = doc.key.language == "rust";
        if rust && !usable(doc) && doc.declarations.iter().any(|d| d.kind == "implementation") {
            // Its impls' traits and self types are unproved.
            rust_open = true;
        }
        match headers {
            Headers::None => {}
            Headers::Bases(counts) => {
                charge(doc.semantic.relationships.len())?;
                let mut matched: BTreeMap<u32, usize> = BTreeMap::new();
                for relationship in &doc.semantic.relationships {
                    let Some(&source) = sids[index].get(relationship.source_syntax_id.as_str())
                    else {
                        continue;
                    };
                    let internal = relationship
                        .target
                        .as_ref()
                        .map(|(target, sid)| id(*target, sid));
                    match internal {
                        Some(Some(target)) => {
                            supers.entry((doc_id, source)).or_default().push(target);
                            *matched.entry(source).or_default() += 1;
                        }
                        // An external base ends the walk without making it incomplete.
                        None if relationship.metadata.get("semanticBoundary").as_deref()
                            != Some(&json!(true)) =>
                        {
                            *matched.entry(source).or_default() += 1;
                        }
                        _ => {}
                    }
                }
                for (&decl, count) in counts {
                    if count.is_some_and(|count| matched.get(&decl).copied().unwrap_or(0) >= count)
                    {
                        complete.insert((doc_id, decl));
                    }
                }
            }
            Headers::Rust(RustHeaders { impls, traits, .. }) => {
                charge(doc.semantic.anchors.len() + impls.len() + traits.len())?;
                let bindings = TypeBindings::new(doc);
                let type_id = |target, sid: &str| id(target, sid).filter(|&t| is_type(t));
                let resolve = |leaf: Leaf| bindings.resolve(leaf, &type_id);
                for header in impls {
                    let (self_id, applies_to_all) =
                        bindings.prove_impl_self(header, &type_id, &parameters);
                    // Members of an impl for only some instantiations belong to no proved
                    // type: their calls and callers are unproven, never the type's own.
                    impl_selves.insert(
                        (doc_id, header.declaration),
                        self_id.ok().flatten().filter(|_| applies_to_all),
                    );
                    let Some(trait_leaf) = header.trait_leaf else {
                        continue;
                    };
                    let trait_id = match trait_leaf.map(resolve) {
                        Some(Resolved::Type(t)) => Some(Some(t)),
                        Some(Resolved::External) => None,
                        Some(Resolved::Missing) | None => Some(None),
                    };
                    match (self_id, trait_id) {
                        (_, None) | (Ok(None), _) => {}
                        // An impl for only some types of that name (`X<u8>`) proves nothing
                        // about a caller's `X<String>`: X's closure is incomplete.
                        (Ok(Some(x)), Some(Some(_))) if !applies_to_all => {
                            incomplete.insert(x);
                        }
                        (Ok(Some(x)), Some(Some(t))) => supers.entry(x).or_default().push(t),
                        (Ok(Some(x)), Some(None)) => {
                            incomplete.insert(x);
                        }
                        (Err(()), Some(Some(t))) => {
                            open_traits.insert(t);
                        }
                        (Err(()), Some(None)) => rust_open = true,
                    }
                }
                for (decl, bounds) in traits {
                    let trait_id = (doc_id, *decl);
                    let Some(bounds) = bounds else {
                        incomplete.insert(trait_id);
                        continue;
                    };
                    for bound in bounds {
                        match bound.map(resolve) {
                            Some(Resolved::Type(u)) => supers.entry(trait_id).or_default().push(u),
                            Some(Resolved::External) => {}
                            Some(Resolved::Missing) | None => {
                                incomplete.insert(trait_id);
                            }
                        }
                    }
                }
                for (decl, d) in doc.declarations.iter().enumerate() {
                    if d.kind == "type" {
                        complete.insert((
                            doc_id,
                            u32::try_from(decl)
                                .context("bounded_work: access rule declarations")?,
                        ));
                    }
                }
            }
        }
    }
    // An impl in one document can leave a type of another incomplete.
    complete.retain(|id| !incomplete.contains(id));
    let mut owners_by_doc: BTreeMap<String, BTreeMap<String, DocumentOwners>> = BTreeMap::new();
    for (index, doc) in documents.iter().enumerate() {
        check()?;
        charge(doc.declarations.len())?;
        let doc_id = u32::try_from(index).context("bounded_work: access rule documents")?;
        let owners = owners(doc, doc_id, &impl_selves);
        owners_by_doc
            .entry(doc.key.language.clone())
            .or_default()
            .insert(
                doc.key.path.clone(),
                DocumentOwners {
                    rust: doc.key.language == "rust",
                    owners,
                    by_sid: sids[index]
                        .iter()
                        .map(|(sid, &decl)| ((*sid).to_owned(), decl))
                        .collect(),
                },
            );
    }
    let mut closures = BTreeMap::new();
    for &start in supers.keys() {
        check()?;
        let mut members = BTreeSet::from([start]);
        let mut queue = vec![start];
        while let Some(current) = queue.pop() {
            charge(1)?;
            for &next in supers.get(&current).into_iter().flatten() {
                if members.insert(next) {
                    queue.push(next);
                }
            }
        }
        let closure_complete = members.iter().all(|member| complete.contains(member));
        closures.insert(
            start,
            Closure {
                members,
                complete: closure_complete,
            },
        );
    }
    Ok(CallOracle {
        documents: owners_by_doc,
        closures,
        complete,
        open_traits,
        rust_open,
    })
}

fn same_outcome(a: &SemanticOutcome, b: &SemanticOutcome) -> bool {
    match (a, b) {
        (SemanticOutcome::Internal(x, s), SemanticOutcome::Internal(y, t)) => x == y && s == t,
        (SemanticOutcome::External(_), SemanticOutcome::External(_)) => true,
        _ => false,
    }
}

/// Each declaration's owner: the innermost type, or Rust impl, that is it or contains it.
fn owners(
    doc: &DocumentInput,
    doc_id: u32,
    impl_selves: &BTreeMap<TypeId, Option<TypeId>>,
) -> Vec<Owner> {
    let rust = doc.key.language == "rust";
    let typed = |d: &Declaration| d.kind == "type" || (rust && d.kind == "implementation");
    let mut order: Vec<usize> = (0..doc.declarations.len()).collect();
    order.sort_by_key(|&i| {
        let d = &doc.declarations[i];
        (d.range.start, std::cmp::Reverse(d.range.end), !typed(d), i)
    });
    let mut owners = vec![Owner::Free; doc.declarations.len()];
    let mut stack: Vec<usize> = Vec::new();
    for i in order {
        let d = &doc.declarations[i];
        while let Some(&top) = stack.last() {
            let t = &doc.declarations[top];
            if t.range.start <= d.range.start && d.range.end <= t.range.end {
                break;
            }
            stack.pop();
        }
        if typed(d) {
            stack.push(i);
        }
        owners[i] = match stack.last() {
            None => Owner::Free,
            Some(&top) => {
                let id = (doc_id, top as u32);
                if doc.declarations[top].kind == "implementation" {
                    impl_selves
                        .get(&id)
                        .copied()
                        .flatten()
                        .map_or(Owner::Unknown, Owner::Type)
                } else {
                    Owner::Type(id)
                }
            }
        };
    }
    owners
}
