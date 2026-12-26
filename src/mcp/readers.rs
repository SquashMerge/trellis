//! What an evidence reader takes from its call, and the prompt's reader (#1053).

use super::{ARCHITECTURE_ANSWER_TIME, EvidenceToolRead, architecture};

/// What every reader takes from its call: all references or `Copy`.
#[derive(Clone, Copy)]
pub(super) struct ReadCx<'a> {
    pub id: &'a serde_json::Value,
    /// The answering root.
    pub root: &'a std::path::Path,
    pub modern: bool,
    /// `trellis mcp --text-results` (#1825): the client shows the model the answer's text.
    pub text_results: bool,
    pub deadline: std::time::Instant,
    pub cancel: &'a std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// The target `trellis_show` checked in its admitted read (#818).
    pub show_target: &'a std::sync::Mutex<
        Option<(
            crate::daemon::view_request::ViewTarget,
            crate::model::IndexPin,
        )>,
    >,
    /// Whether the last Explore attempt found a rules file (#1940).
    pub ruled: &'a std::sync::atomic::AtomicBool,
}

/// The architecture prompt: the rules file and the pinned references evidence.
pub(super) fn prompt_read<'a>(
    cx: ReadCx<'a>,
    args: &'a serde_json::Map<String, serde_json::Value>,
) -> Option<EvidenceToolRead<'a>> {
    let ReadCx {
        id,
        deadline,
        cancel,
        ..
    } = cx;
    let arguments = serde_json::Value::Object(args.clone());
    Some(Box::new(move |runtime, response, _sampled, _query| {
        let mut check = || {
            if cancel.load(std::sync::atomic::Ordering::Acquire)
                || runtime.mcp_clock_now() >= deadline
            {
                anyhow::bail!("deadline_exceeded: architecture projection");
            }
            Ok(())
        };
        match runtime.architecture_tool(response, "prompt", &arguments, &mut check) {
            Ok(payload) => {
                let semantic = architecture::uses_semantic_evidence(&payload);
                Ok(architecture::envelope_with(id, payload, semantic))
            }
            // Time is left for the owner: wait for it outside this read.
            Err(error)
                if error
                    .downcast_ref::<crate::http::architecture::ArchitectureBuilding>()
                    .is_some()
                    && deadline.saturating_duration_since(runtime.mcp_clock_now())
                        > ARCHITECTURE_ANSWER_TIME =>
            {
                Err(error)
            }
            Err(error) if crate::store::cli_read_retryable_contention(&error) => Err(error),
            Err(error) => Ok(architecture::failure(id, &error)),
        }
    }))
}

/// #1690: the places a callers answer lists as gap candidates that spell its name, for the
/// producer read to say which of them are its producer calls: each one's path, line and first
/// byte.
pub(super) fn gap_candidates(
    unmeasured: &crate::store::unmeasured::Unmeasured,
) -> Vec<(String, u64, std::ops::Range<usize>)> {
    unmeasured
        .textual
        .iter()
        .flat_map(|textual| &textual.candidates)
        .filter(|candidate| candidate.cause == "name")
        .filter_map(|candidate| {
            let written = candidate.written.clone()?;
            Some((candidate.path.clone(), candidate.line, written))
        })
        .collect()
}
