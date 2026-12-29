//! #1855: which named function holds each closure of a document. A closure has no name, so
//! no call names it; the call graph, the outgoing calls and their producer references go
//! through it to that function. Pure over shared records; the caller reads the source.
use crate::native_records::{Declaration, Key};
use anyhow::Result;
use std::{borrow::Cow, collections::BTreeMap};

/// Reads the document's source, `None` when the caller has none.
pub(crate) type ReadSource<'a, 's> = &'a mut dyn FnMut() -> Result<Option<Cow<'s, [u8]>>>;

/// Whether the second declaration is a name that the third, a closure, is the whole value of.
/// The first are those around the name.
type NamesValue<'a> = dyn FnMut(&[&Declaration], &Declaration, &Declaration) -> Result<bool> + 'a;

/// Whether `declaration` is a closure: a Rust closure, a JavaScript or TypeScript arrow
/// function, or a Java or Python lambda.
pub(crate) fn is_closure(declaration: &Declaration) -> bool {
    declaration.kind == "anonymousFunction"
}

/// #1886: whether a closure is an unnamed `function` expression. An arrow function has no such
/// keyword. What names, lists or finds the code in one looks past it, to what is around it.
pub(crate) fn is_unnamed_function(declaration: &Declaration) -> bool {
    is_closure(declaration)
        && declaration
            .header
            .modifiers
            .iter()
            .any(|modifier| modifier == "function")
}

/// Whether `key`, the ancestor at `depth` of a declaration, is an unnamed `function` expression.
/// `around` are declarations of the document that include that ancestor.
pub(crate) fn is_unnamed_ancestor<'a>(
    key: &Key,
    depth: usize,
    mut around: impl Iterator<Item = &'a Declaration>,
) -> bool {
    key.kind == "anonymousFunction"
        && around.any(|d| d.ancestors.len() == depth && d.key == *key && is_unnamed_function(d))
}

/// Whether a declaration of this kind owns the calls written in it (#801).
pub(crate) fn is_executable(kind: &str) -> bool {
    is_container(kind) || is_function(kind) || kind == "anonymousFunction"
}

/// The nearest declaration around each unnamed `function` expression of a document that isn't
/// one itself and whose kind `counts`.
pub(crate) fn around_unnamed_functions(
    declarations: &[Declaration],
    counts: fn(&str) -> bool,
) -> BTreeMap<&str, &Declaration> {
    let mut found = BTreeMap::new();
    if !declarations.iter().any(is_unnamed_function) {
        return found;
    }
    let ordered = outermost_first(declarations.iter().collect());
    let mut around: Vec<&Declaration> = Vec::new();
    for declaration in ordered {
        leave(&mut around, declaration);
        if !is_unnamed_function(declaration) {
            if counts(&declaration.kind) {
                around.push(declaration);
            }
        } else if let Some(&holder) = around.last() {
            found.insert(declaration.syntax_id.as_str(), holder);
        }
    }
    found
}

/// The #801 executable containers that are neither a function nor a closure.
fn is_container(kind: &str) -> bool {
    matches!(kind, "module" | "namespace" | "type" | "implementation")
}

fn is_function(kind: &str) -> bool {
    matches!(kind, "function" | "method" | "constructor")
}

/// How many declarations are around `declaration`: `ancestors` leaves out the file's module.
fn depth(declaration: &Declaration) -> usize {
    if declaration.kind == "module" && declaration.ancestors.is_empty() {
        0
    } else {
        declaration.ancestors.len() + 1
    }
}

/// Declarations by position, each before those in it.
fn outermost_first(mut declarations: Vec<&Declaration>) -> Vec<&Declaration> {
    declarations.sort_by_key(|d| (d.range.start, std::cmp::Reverse(d.range.end), depth(d)));
    declarations
}

/// Leaves in `around` only the declarations around `next`, the one that follows them.
fn leave(around: &mut Vec<&Declaration>, next: &Declaration) {
    while around
        .last()
        .is_some_and(|last| last.range.end < next.range.end || depth(last) >= depth(next))
    {
        around.pop();
    }
}

/// #2016: the file-level `const`s of a JavaScript or TypeScript document whose whole value is an
/// arrow function or an unnamed `function` expression. TypeScript can make a property of a
/// `const` in a namespace, so none of those counts. In source order.
pub(crate) fn function_constants<'a>(
    declarations: Vec<&'a Declaration>,
    source: &[u8],
) -> Vec<&'a Declaration> {
    let mut around: Vec<&Declaration> = Vec::new();
    let mut found = Vec::new();
    for declaration in outermost_first(declarations) {
        leave(&mut around, declaration);
        if is_closure(declaration)
            && let Some((&holder, outside)) = around.split_last()
            && holder.is_js_const()
            && has_simple_name(source, holder)
            && holder.ancestors.iter().all(|key| key.kind != "namespace")
            && may_name_value(outside, holder, declaration)
            && is_whole_value(source, holder, declaration)
        {
            found.push(holder);
        }
        around.push(declaration);
    }
    found.sort_unstable_by_key(|constant| constant.range.start);
    found
}

/// Whether `declaration` is named by an identifier, not by a pattern such as `{ a, b }`.
fn has_simple_name(source: &[u8], declaration: &Declaration) -> bool {
    declaration
        .name_range
        .as_ref()
        .and_then(|name| source.get(name.start))
        .is_some_and(|first| !matches!(first, b'{' | b'['))
}

/// Whether `holder` may be the file- or class-level variable or field that `closure` is the
/// whole value of, in a language that calls the closure by that name (`const load = () => …`).
/// The two end together only when nothing wraps the closure; [`is_whole_value`] checks what
/// is before it.
///
/// What `holder` may be in says that it is such a name. A JavaScript variable in a class is
/// local to its `static` block; a Python variable in a variable is `b` of `a = b = …`. An
/// unnamed `function` around top-level code doesn't count (#1886): one with only namespaces and
/// other such functions around it. `around` are the declarations around `holder`.
fn may_name_value(around: &[&Declaration], holder: &Declaration, closure: &Declaration) -> bool {
    let within: &[&str] = match (holder.document.language.as_str(), holder.kind.as_str()) {
        ("javascript" | "typescript", "variable") => &["namespace"],
        // A class can be a name's or another field's value.
        ("javascript" | "typescript", "field") => &["namespace", "type", "variable", "field"],
        ("python", "variable") => &["type"],
        _ => return false,
    };
    let mut top_level = true;
    holder.range.end == closure.range.end
        && holder.ancestors.iter().enumerate().all(|(depth, key)| {
            if top_level && is_unnamed_ancestor(key, depth, around.iter().copied()) {
                return true;
            }
            top_level &= key.kind == "namespace";
            within.contains(&key.kind.as_str())
        })
}

/// Whether only an optional type and one `=` are between `holder`'s name and `closure`, so
/// not `const load = flag ? () => a() : () => b()`. A type can hold `=>`, never `=`.
fn is_whole_value(source: &[u8], holder: &Declaration, closure: &Declaration) -> bool {
    let Some(between) = holder
        .name_range
        .as_ref()
        .and_then(|name| source.get(name.end..closure.range.start))
    else {
        return false;
    };
    let between = between.trim_ascii_end();
    let equals = between
        .iter()
        .enumerate()
        .filter(|(at, byte)| **byte == b'=' && between.get(at + 1) != Some(&b'>'))
        .count();
    between.ends_with(b"=") && equals == 1
}

#[derive(Clone, Debug)]
struct Closure {
    /// The nearest named function around the closure.
    function: Option<String>,
    /// The closure directly around it inside that function.
    outer: Option<String>,
    /// With no named function around it, the innermost other executable container.
    container: Option<String>,
}

/// One document's closures, by syntax ID.
#[derive(Clone, Debug, Default)]
pub(crate) struct Closures {
    closures: BTreeMap<String, Closure>,
    /// The closures of each named function that holds any.
    functions: BTreeMap<String, Vec<String>>,
    /// The closures written in each declaration that is neither a function nor a closure, with
    /// no named function between: their calls aren't the declaration's.
    left_out: BTreeMap<String, Vec<String>>,
}

impl Closures {
    /// Reads the closures of one document's `declarations`, in one sweep over their ranges.
    /// `source` is read at most once, and only when a name may have a closure as its value.
    pub(crate) fn new<'a>(
        declarations: impl IntoIterator<Item = &'a Declaration>,
        source: ReadSource<'_, '_>,
    ) -> Result<Self> {
        let ordered: Vec<&Declaration> = declarations.into_iter().collect();
        if !ordered.iter().any(|declaration| is_closure(declaration)) {
            return Ok(Self::default());
        }
        let ordered = outermost_first(ordered);
        // The declarations around the current one, outermost first.
        let mut around: Vec<&Declaration> = Vec::new();
        let mut closures = BTreeMap::new();
        let mut left_out = BTreeMap::<String, Vec<String>>::new();
        let mut text = None;
        let mut names_value = |around: &[&Declaration],
                               holder: &Declaration,
                               closure: &Declaration|
         -> Result<bool> {
            if !may_name_value(around, holder, closure) {
                return Ok(false);
            }
            if text.is_none() {
                text = Some(source()?.unwrap_or_default());
            }
            Ok(is_whole_value(
                text.as_deref().unwrap_or_default(),
                holder,
                closure,
            ))
        };
        for declaration in ordered {
            leave(&mut around, declaration);
            if is_closure(declaration) {
                let (closure, holders) = Self::resolve(declaration, &around, &mut names_value)?;
                for holder in holders {
                    left_out
                        .entry(holder.syntax_id.clone())
                        .or_default()
                        .push(declaration.syntax_id.clone());
                }
                closures.insert(declaration.syntax_id.clone(), closure);
            }
            around.push(declaration);
        }
        let mut functions = BTreeMap::<String, Vec<String>>::new();
        for (id, closure) in &closures {
            if let Some(function) = &closure.function {
                functions
                    .entry(function.clone())
                    .or_default()
                    .push(id.clone());
            }
        }
        Ok(Self {
            closures,
            functions,
            left_out,
        })
    }

    /// The closure's named function and outer closure, and the other declarations it is in up
    /// to that function.
    fn resolve<'a>(
        closure: &Declaration,
        around: &[&'a Declaration],
        names_value: &mut NamesValue<'_>,
    ) -> Result<(Closure, Vec<&'a Declaration>)> {
        let mut outer = None;
        let mut holders = Vec::new();
        let mut inner = closure;
        for (at, &declaration) in around.iter().enumerate().rev() {
            if is_function(&declaration.kind)
                || is_closure(inner) && names_value(&around[..at], declaration, inner)?
            {
                let closure = Closure {
                    function: Some(declaration.syntax_id.clone()),
                    outer,
                    container: None,
                };
                return Ok((closure, holders));
            }
            if !is_closure(declaration) {
                holders.push(declaration);
            } else if outer.is_none() {
                outer = Some(declaration.syntax_id.clone());
            }
            inner = declaration;
        }
        let closure = Closure {
            function: None,
            outer,
            container: holders
                .iter()
                .find(|holder| is_container(&holder.kind))
                .map(|holder| holder.syntax_id.clone()),
        };
        Ok((closure, holders))
    }

    /// Whether `id` is one of the document's closures.
    pub(crate) fn holds(&self, id: &str) -> bool {
        self.closures.contains_key(id)
    }

    /// The nearest named function around the closure `id`, if one holds it.
    pub(crate) fn function(&self, id: &str) -> Option<&str> {
        self.closures.get(id)?.function.as_deref()
    }

    /// #1872: each closure and the declaration a rule counts its calls for: its named function,
    /// or without one the container that would own the calls if there were no closure.
    pub(crate) fn counted_for(&self) -> impl Iterator<Item = (&str, &str)> {
        self.closures.iter().filter_map(|(id, closure)| {
            let owner = closure.function.as_ref().or(closure.container.as_ref())?;
            Some((id.as_str(), owner.as_str()))
        })
    }

    /// The closures whose calls belong to `id`: of a function, those it is the nearest named
    /// function of; of a closure, those nested in it with no named function between.
    pub(crate) fn within(&self, id: &str) -> Vec<&str> {
        if !self.closures.contains_key(id) {
            let held = self.functions.get(id);
            return held.into_iter().flatten().map(String::as_str).collect();
        }
        let nested = |closure: &Closure| {
            let mut outer = closure.outer.as_deref();
            while let Some(around) = outer.filter(|around| *around != id) {
                outer = self.closures[around].outer.as_deref();
            }
            outer.is_some()
        };
        self.closures
            .iter()
            .filter(|(_, closure)| nested(closure))
            .map(|(closure, _)| closure.as_str())
            .collect()
    }

    /// The closures written in `id` whose calls aren't its own and belong to no named function
    /// in it: those of a `static`, a class's field or a local name, for example.
    pub(crate) fn left_out(&self, id: &str) -> impl Iterator<Item = &str> {
        let closures = self.left_out.get(id);
        closures.into_iter().flatten().map(String::as_str)
    }
}
