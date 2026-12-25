//! The store reads behind Explore's `callees`: a declaration's measured calls, and the binding
//! that the selected evidence gives each of them. Not every test binary uses all of it.
#![allow(dead_code)]
use anyhow::{Context, Result};
use std::time::Instant;
use trellis::{
    model::IndexPin,
    native_evidence::Call,
    semantic_evidence::Target,
    store::{CallSemantic, McpSemantic, Store},
};

pub struct Callees {
    pub calls: Vec<Call>,
    /// The calls of closures that no named function links to the declaration, not listed.
    pub left_out: usize,
    /// The binding of the call at the same index is in `semantic.calls`.
    pub semantic: McpSemantic,
}

impl Callees {
    /// The calls spelled `callee`, with their bindings.
    pub fn named(&self, callee: &str) -> Vec<(&Call, Option<&CallSemantic>)> {
        self.rows()
            .filter(|(call, _)| call.spelling.as_deref() == Some(callee))
            .collect()
    }

    pub fn rows(&self) -> impl Iterator<Item = (&Call, Option<&CallSemantic>)> {
        self.calls
            .iter()
            .zip(self.semantic.calls.iter().map(Option::as_ref))
    }
}

/// The declaration that a binding names, followed or not.
pub fn declared(bound: &CallSemantic) -> Option<(&str, &str)> {
    match bound.binding.declared_target.as_ref()? {
        Target::Internal {
            syntax_id,
            document,
            ..
        } => Some((syntax_id, &document.path)),
        Target::External { .. } => None,
    }
}

pub fn callees(
    store: &Store,
    pin: IndexPin,
    producer: Option<&str>,
    declaration: &str,
) -> Result<Callees> {
    let read = store.evidence_response()?;
    let outgoing = read
        .mcp_native_outgoing(
            declaration,
            Some(pin),
            None,
            &Instant::now,
            Instant::now() + trellis::testing::HANG_BACKSTOP,
            &mut || Ok(()),
        )?
        .context("the declaration isn't in the index")?;
    let document = (*outgoing.owner.selected.declaration.document).clone();
    let left_out = outgoing.left_out;
    let calls: Vec<_> = outgoing
        .calls
        .into_iter()
        .map(|call| call.selected.call)
        .collect();
    let semantic = read.mcp_native_call_semantics(
        producer,
        &document,
        &calls,
        std::iter::once(&document),
        &mut || Ok(()),
    )?;
    read.finish(Callees {
        calls,
        left_out,
        semantic,
    })
}
