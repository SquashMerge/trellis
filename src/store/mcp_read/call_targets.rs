//! #2005, #2006: what the callers of a declaration are searched by, and what their bindings can
//! name.
use super::super::semantic_display::{CallOf, CallSemantic, CalledAs};
use super::*;
use crate::source_shapes::{ClassAround, classes_around, created_with_new};

/// What the callers of one selected declaration are searched by.
#[derive(Clone, Debug, Default)]
pub struct CallTargets {
    /// The declarations that a call's binding can name: the first `own` prove a call of the
    /// selected one, the others only point at it.
    ids: Vec<String>,
    own: usize,
    /// The names searched: the declaration's and, for a constructor, its class's.
    pub(super) names: Vec<String>,
    /// A JavaScript or TypeScript constructor is selected, which only `new` calls.
    pub(super) constructor: bool,
    /// Calls that create an object can't be searched for (`constructorCalls`).
    pub unsearched: bool,
    /// The file of the selected declaration exports a value made with it, whose users aren't
    /// followed back to it (`exportNotFollowed`, #2059). The reader of the file sets it.
    pub exported_in_value: bool,
    /// For a declaration that is mostly used without a call (#2116). The reader of its uses sets it.
    pub mostly_uses: Option<OtherUses>,
}

/// How the list of uses stands for a declaration that is mostly used without a call (#2116).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OtherUses {
    /// A searched file has no current or whole evidence, a listed use isn't by current evidence, or
    /// there are too many uses (`usesNotChecked`).
    NotChecked,
    /// Only a use that the type checker didn't resolve or report, or that Trellis couldn't match,
    /// can be missing (`unresolvedUses`).
    Checked,
}

impl CallTargets {
    /// The calls of `declaration` by its own name only.
    pub(crate) fn plain(declaration: &Declaration) -> Self {
        Self {
            ids: vec![declaration.syntax_id.clone()],
            own: 1,
            names: declaration.lookup_key.iter().cloned().collect(),
            constructor: false,
            unsearched: false,
            exported_in_value: false,
            mostly_uses: None,
        }
    }

    /// The name searched besides the declaration's own.
    pub fn other_name(&self) -> Option<&str> {
        self.names.get(1).map(String::as_str)
    }

    pub(super) fn ids(&self) -> &[String] {
        &self.ids
    }

    pub fn of(&self, site: CalledAs) -> CallOf<'_> {
        let (own, siblings) = self.ids.split_at(self.own);
        CallOf {
            own,
            siblings,
            site,
        }
    }
}

/// Whether a call is a `new` call, by the text before its measured name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum NewCall {
    No,
    Yes,
    /// It starts with `new`, which can belong to another call or to `new.target`.
    Unclear,
}

/// The lookup key of `call`'s measured name, and whether it is a `new` call. `None` when
/// `source` doesn't have the call.
pub(super) fn new_call(
    call: &crate::native_records::Call,
    source: &[u8],
) -> Option<(String, NewCall)> {
    let name = call.callee_range.as_ref()?;
    let before = source.get(call.range.start..name.start)?;
    let name = std::str::from_utf8(source.get(name.start..name.end)?).ok()?;
    let key = crate::native_records::lookup(&call.document.language, name).ok()?;
    Some((key, is_new(before)))
}

/// `new X()` and `new a.b.X()` are `new` calls. `new Factory().X()`, `new /* x */ X()` and
/// `new .target.X()` can't be told from the text alone. A character outside ASCII after `new` can
/// be a space or belong to a name.
pub(super) fn is_new(before: &[u8]) -> NewCall {
    let in_name = |byte: &u8| {
        byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'$' | b'\\') || !byte.is_ascii()
    };
    let Some(rest) = before.strip_prefix(b"new") else {
        return NewCall::No;
    };
    if rest
        .first()
        .is_some_and(|byte| byte.is_ascii() && in_name(byte))
    {
        return NewCall::No;
    }
    let path = rest.trim_ascii_start();
    let dotted = || {
        path.strip_suffix(b".").is_some_and(|path| {
            path.split(|byte| *byte == b'.').all(|part| {
                part.first().is_some_and(|byte| !byte.is_ascii_digit()) && part.iter().all(in_name)
            })
        })
    };
    if path.len() < rest.len() && (path.is_empty() || dotted()) {
        NewCall::Yes
    } else {
        NewCall::Unclear
    }
}

impl EvidenceResponse {
    /// How the callers of `chosen`, a declaration of the file `source`, are searched. For a
    /// JavaScript or TypeScript class, a call can name a constructor written in it, which `new`
    /// is resolved to (#2005). Only a constructor and a Java type need the file parsed.
    pub(super) fn call_targets(
        &self,
        chosen: &Declaration,
        source: &[u8],
        selected: &ReadRevision,
        check: &mut dyn FnMut() -> Result<()>,
    ) -> Result<CallTargets> {
        let mut targets = CallTargets::plain(chosen);
        match (&*chosen.document.language, chosen.kind.as_str()) {
            ("javascript" | "typescript", "type") => {
                targets.ids.extend(
                    self.declarations_beside(chosen, selected)?
                        .into_iter()
                        .filter(|d| d.is_constructor_of(chosen))
                        .map(|d| d.syntax_id),
                );
                targets.own = targets.ids.len();
            }
            ("javascript" | "typescript", _) if chosen.is_js_constructor() => {
                self.constructor_targets(chosen, source, selected, &mut targets, check)?;
            }
            ("python", _) => {
                targets.unsearched =
                    matches!(chosen.lookup_key.as_deref(), Some("__init__" | "__new__"))
                        && matches!(chosen.kind.as_str(), "function" | "method")
                        && chosen
                            .ancestors
                            .last()
                            .is_some_and(|parent| parent.kind == "type");
            }
            ("java", "constructor") => targets.unsearched = true,
            ("java", "type") => {
                targets.unsearched = created_with_new(
                    source,
                    chosen.name_range.as_ref().map(|name| name.start),
                    check,
                )?;
            }
            _ => {}
        }
        Ok(targets)
    }

    fn declarations_beside(
        &self,
        chosen: &Declaration,
        selected: &ReadRevision,
    ) -> Result<Vec<Declaration>> {
        let scope = v8_native_scope_for(&self.db, &chosen.document, selected)?
            .ok_or_else(|| self.corrupt_evidence("store_unavailable: selected document scope"))?;
        read_native_declarations_v8(&self.db, &scope, None, true)
    }

    /// The class is read from the source: the declaration that holds the constructor can be
    /// one around the class, whose name `new` doesn't call.
    fn constructor_targets(
        &self,
        chosen: &Declaration,
        source: &[u8],
        selected: &ReadRevision,
        targets: &mut CallTargets,
        check: &mut dyn FnMut() -> Result<()>,
    ) -> Result<()> {
        let beside = self.declarations_beside(chosen, selected)?;
        let name_start = |d: &Declaration| d.name_range.as_ref().map(|name| name.start);
        let around = classes_around(
            &chosen.document,
            source,
            [chosen]
                .into_iter()
                .chain(beside.iter().filter(|d| d.is_js_constructor()))
                .filter_map(name_start),
            check,
        )?;
        let class_of = |d: &Declaration| name_start(d).and_then(|start| around.get(&start));
        let class = match class_of(chosen) {
            Some(ClassAround::NoClass) => return Ok(()),
            Some(ClassAround::Class { start, name }) => Some((start, name)),
            None => None,
        };
        targets.constructor = true;
        let name = class.and_then(|(_, name)| name.as_ref());
        targets.unsearched = true;
        if let Some(name) = name {
            let text = source
                .get(name.clone())
                .and_then(|name| std::str::from_utf8(name).ok())
                .ok_or_else(|| self.corrupt_evidence("store_unavailable: class name"))?;
            // Without the key that calls are found by, they can't be searched for.
            if let Ok(key) = crate::native_records::lookup(&chosen.document.language, text) {
                targets.unsearched = false;
                if !targets.names.contains(&key) {
                    targets.names.push(key);
                }
            }
        }
        for other in &beside {
            let sibling = if other.kind == "type" {
                name.is_some_and(|name| name_start(other) == Some(name.start))
            } else {
                other.is_js_constructor()
                    && other.syntax_id != chosen.syntax_id
                    && matches!(
                        (class_of(other), class),
                        (Some(ClassAround::Class { start, .. }), Some((own, _))) if start == own
                    )
            };
            if sibling {
                targets.ids.push(other.syntax_id.clone());
            }
        }
        Ok(())
    }

    /// Whether the binding names only a property or something external, neither of which says
    /// what a `new` call of it runs.
    pub(super) fn names_a_property(
        &self,
        bound: &CallSemantic,
        selected: &ReadRevision,
    ) -> Result<bool> {
        Ok(match &bound.binding.declared_target {
            Some(sem::Target::External { .. }) => true,
            Some(sem::Target::Internal {
                syntax_id,
                document,
                ..
            }) => match v8_native_scope_for(&self.db, document, selected)? {
                Some(scope) => read_native_declarations_v8(&self.db, &scope, None, true)?
                    .iter()
                    .any(|d| d.syntax_id == *syntax_id && d.kind == "field"),
                None => false,
            },
            _ => false,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_text_before_the_name_tells_a_new_call() {
        for (new, texts) in [
            (
                NewCall::Yes,
                &[
                    "new ",
                    "new\n\t",
                    "new a.",
                    "new  a.$b_1.",
                    "new this.",
                    "new é.",
                ][..],
            ),
            (
                NewCall::No,
                &["", "newest.", "a.new.", "new1.", "new\\u00e4.", "await "],
            ),
            (
                NewCall::Unclear,
                &[
                    "new",
                    "new/* x */ ",
                    "new /* x */ ",
                    "new Factory().",
                    "new .target.",
                    "new.target.",
                    "new a..",
                    "new a?.",
                    "new a[0].",
                    "new a .",
                    "new (",
                    "new 1.",
                    "new\u{a0}",
                    "new\u{2028}",
                    "new\u{feff}a.",
                    "newä.",
                ],
            ),
        ] {
            for text in texts {
                assert_eq!(is_new(text.as_bytes()), new, "{text:?}");
            }
        }
    }
}
