//! #1855: which named function holds each closure of a document. A closure has no name, so
//! no call names it; the call graph, the outgoing calls and their producer references go
//! through it to that function. Pure over shared records, with no I/O.
use crate::native_records::Declaration;
use std::collections::BTreeMap;

/// Whether `declaration` is a closure: a Rust closure, a JavaScript or TypeScript arrow
/// function, or a Java or Python lambda.
pub(crate) fn is_closure(declaration: &Declaration) -> bool {
    declaration.kind == "anonymousFunction"
}

fn is_function(kind: &str) -> bool {
    matches!(kind, "function" | "method" | "constructor")
}

/// The file- or class-level variable or field `holder` that `closure` is the whole value of, in
/// a language that calls the closure by that name (`const load = () => …`). The two end
/// together only when nothing wraps the closure.
fn names_value(holder: &Declaration, closure: &Declaration) -> bool {
    matches!(holder.kind.as_str(), "variable" | "field")
        && matches!(
            holder.document.language.as_str(),
            "javascript" | "typescript" | "python"
        )
        && holder.range.end == closure.range.end
        && !holder
            .ancestors
            .iter()
            .any(|key| is_function(&key.kind) || key.kind == "anonymousFunction")
}

#[derive(Clone, Debug)]
struct Closure {
    /// The nearest named function around the closure.
    function: Option<String>,
    /// The closure directly around it inside that function.
    outer: Option<String>,
}

/// One document's closures, by syntax ID.
#[derive(Clone, Debug, Default)]
pub(crate) struct Closures {
    closures: BTreeMap<String, Closure>,
    /// The closures of each named function that holds any.
    functions: BTreeMap<String, Vec<String>>,
}

impl Closures {
    /// Reads the closures of one document's `declarations`, in one sweep over their ranges.
    pub(crate) fn new<'a>(declarations: impl IntoIterator<Item = &'a Declaration>) -> Self {
        let mut ordered: Vec<&Declaration> = declarations.into_iter().collect();
        if !ordered.iter().any(|declaration| is_closure(declaration)) {
            return Self::default();
        }
        ordered.sort_by_key(|d| {
            (
                d.range.start,
                std::cmp::Reverse(d.range.end),
                d.ancestors.len(),
            )
        });
        // The declarations around the current one, outermost first.
        let mut around: Vec<&Declaration> = Vec::new();
        let mut closures = BTreeMap::new();
        for declaration in ordered {
            while around.last().is_some_and(|last| {
                last.range.end < declaration.range.end
                    || last.ancestors.len() >= declaration.ancestors.len()
            }) {
                around.pop();
            }
            if is_closure(declaration) {
                closures.insert(
                    declaration.syntax_id.clone(),
                    Self::resolve(declaration, &around),
                );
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
        Self {
            closures,
            functions,
        }
    }

    fn resolve(closure: &Declaration, around: &[&Declaration]) -> Closure {
        let mut outer = None;
        let mut inner = closure;
        for &declaration in around.iter().rev() {
            if is_function(&declaration.kind)
                || is_closure(inner) && names_value(declaration, inner)
            {
                return Closure {
                    function: Some(declaration.syntax_id.clone()),
                    outer,
                };
            }
            if is_closure(declaration) && outer.is_none() {
                outer = Some(declaration.syntax_id.clone());
            }
            inner = declaration;
        }
        Closure {
            function: None,
            outer,
        }
    }

    /// The nearest named function around the closure `id`, if one holds it.
    pub(crate) fn function(&self, id: &str) -> Option<&str> {
        self.closures.get(id)?.function.as_deref()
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
}
