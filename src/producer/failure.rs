//! Why a run failed, in a few bounded lines (#967, owner ruling 2026-11-12): the exit, the peak
//! resident set, the last stderr lines, the last stdout lines (#1755) and, where recognizable,
//! a typed reason. It is derived
//! from the run's diagnostics and stored with the record. It reads data only and reaches no
//! producer module that executes.

use super::Diagnostics;
pub use crate::producer_records::Failure;

/// The reason for a Node producer that V8 aborted at its heap limit.
pub const NODE_HEAP_EXHAUSTED: &str = "node_heap_exhausted";
/// The reason for a build in the checkout (#1528) that another build of the same checkout held
/// the build tool's locks against: Gradle waits for the project's `.gradle/` caches, then fails.
pub const BUILD_TOOL_BUSY: &str = "build_tool_busy";
/// At most this many stderr lines, and as many stdout lines, are kept.
pub const MAX_LINES: usize = 10;
/// Each kept line is cut to at most this many bytes, on a character boundary.
pub const MAX_LINE_BYTES: usize = 512;

/// The limits Trellis stops a running producer for.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LimitKind {
    Memory,
    ArtifactBytes,
}

impl LimitKind {
    const ALL: [Self; 2] = [Self::Memory, Self::ArtifactBytes];

    /// The typed reason after `limit_exceeded: `.
    pub fn reason(self) -> &'static str {
        match self {
            Self::Memory => "producer memory",
            Self::ArtifactBytes => "producer artifact bytes",
        }
    }
}

/// Producers that `node` runs; the test stub stands in for one.
fn node_launched(producer: &str) -> bool {
    matches!(
        producer,
        "scip-typescript" | crate::scip_admission::STUB_PRODUCER
    )
}

/// Whether `producer` is a Node producer that V8 aborted at its heap limit: it ended with
/// SIGABRT (or code 134) and its stderr shows V8's heap-limit message.
pub fn node_heap_exhausted(producer: &str, diagnostics: &Diagnostics) -> bool {
    let aborted =
        diagnostics.exit.signal == Some(libc::SIGABRT) || diagnostics.exit.code == Some(134);
    let tail = &diagnostics.stderr_tail;
    node_launched(producer)
        && aborted
        && (tail.contains("Reached heap limit") || tail.contains("JavaScript heap out of memory"))
}

/// Whether a scip-java run's Gradle build failed because another Gradle instance, such as
/// the user's own build of the checkout, held a lock it waited for (#1528). Gradle reports it
/// as "Timeout waiting to lock ... It is currently in use by another Gradle instance" on
/// stdout or stderr.
pub fn build_tool_busy(producer: &str, diagnostics: &Diagnostics) -> bool {
    let busy = |tail: &str| {
        tail.contains("Timeout waiting to lock")
            && tail.contains("in use by another Gradle instance")
    };
    matches!(producer, "scip-java" | crate::scip_admission::STUB_PRODUCER)
        && diagnostics.exit.code.is_some_and(|code| code != 0)
        && (busy(&diagnostics.stderr_tail) || busy(&diagnostics.stdout_tail))
}

fn exit_text(diagnostics: &Diagnostics) -> String {
    exit_label(&diagnostics.exit)
}

/// `code <n>`, `signal <NAME>`, or `unknown` when the exit was not observed.
pub fn exit_label(exit: &super::ExitReport) -> String {
    match (exit.code, &exit.signal_name, exit.signal) {
        (Some(code), _, _) => format!("code {code}"),
        (None, Some(name), _) => format!("signal {name}"),
        (None, None, Some(signal)) => format!("signal {signal}"),
        (None, None, None) => "unknown".to_owned(),
    }
}

fn cut(line: &str) -> String {
    let mut end = line.len().min(MAX_LINE_BYTES);
    while !line.is_char_boundary(end) {
        end -= 1;
    }
    line[..end].to_owned()
}

/// The last `MAX_LINES` non-empty lines of a stream tail, each cut to `MAX_LINE_BYTES`.
pub fn last_lines(tail: &str) -> Vec<String> {
    let lines: Vec<&str> = tail
        .lines()
        .filter(|line| !line.trim().is_empty())
        .collect();
    lines[lines.len().saturating_sub(MAX_LINES)..]
        .iter()
        .map(|line| cut(line))
        .collect()
}

/// A V8 GC trace line: `[pid:0x...]   143012 ms: Mark-Compact ...`.
fn v8_gc(line: &str) -> bool {
    line.trim_start().starts_with('[') && line.contains(" ms: ")
}

/// The lines that say why V8 aborted at its heap limit (#975): its last GC line and its
/// `FATAL ERROR` line, never the native stack frames it prints after them. `None` without
/// a fatal line, which keeps the last-lines rule.
fn heap_lines<'a>(lines: &[&'a str]) -> Option<Vec<&'a str>> {
    let fatal = lines.iter().find(|line| line.starts_with("FATAL ERROR"))?;
    let last_gc = lines.iter().rev().find(|line| v8_gc(line));
    Some(last_gc.into_iter().chain([fatal]).copied().collect())
}

/// The summary of a run that ended `failed` or `cancelled` with diagnostics; `None` otherwise.
pub fn summarize(
    producer: &str,
    failed: bool,
    diagnostics: Option<&Diagnostics>,
) -> Option<Failure> {
    let diagnostics = diagnostics.filter(|_| failed)?;
    let lines: Vec<&str> = diagnostics
        .stderr_tail
        .lines()
        .filter(|line| !line.trim().is_empty())
        .collect();
    let heap = node_heap_exhausted(producer, diagnostics);
    let kept = heap
        .then(|| heap_lines(&lines))
        .flatten()
        .unwrap_or_else(|| lines[lines.len().saturating_sub(MAX_LINES)..].to_vec());
    let reason = if heap {
        Some(NODE_HEAP_EXHAUSTED)
    } else if build_tool_busy(producer, diagnostics) {
        Some(BUILD_TOOL_BUSY)
    } else {
        None
    };
    Some(Failure {
        reason: reason.map(str::to_owned),
        exit: exit_text(diagnostics),
        peak_rss_bytes: diagnostics.peak_rss_bytes,
        stderr_lines: kept.iter().map(|line| cut(line)).collect(),
        stdout_lines: last_lines(&diagnostics.stdout_tail),
    })
}

/// `failure` with the reason its run's typed code already classified (#1547): a resident
/// scip-java build recognizes Gradle's lock timeout as its output streams, so its code says
/// `build_tool_busy` even when the bounded tail no longer holds the lock line.
pub fn with_typed_reason(failure: Option<Failure>, error_code: Option<&str>) -> Option<Failure> {
    failure.map(|mut failure| {
        if failure.reason.is_none()
            && error_code.and_then(|code| code.strip_prefix("producer_failed: "))
                == Some(BUILD_TOOL_BUSY)
        {
            failure.reason = Some(BUILD_TOOL_BUSY.to_owned());
        }
        failure
    })
}

/// The one stderr line `producer run` prints for a failed run.
pub fn cli_line(code: &str, failure: &Failure) -> String {
    let mib = failure.peak_rss_bytes / (1024 * 1024);
    let hint = if failure.reason.as_deref() == Some(NODE_HEAP_EXHAUSTED) {
        "; raise --memory-mib"
    } else {
        ""
    };
    format!(
        "producer run failed: {code} ({}, peak RSS {mib} MiB){hint}",
        failure.exit
    )
}

/// What a run means whose producer succeeded but whose output is over one of Trellis's import
/// limits (#1747): the producer isn't at fault, and nothing in its own lines says so.
/// `None` for a limit Trellis stops a running producer for: it can still exit 0 then, which
/// doesn't say that it finished.
pub fn import_limit_note(producer: &str, code: &str, failure: &Failure) -> Option<String> {
    let limit = code.strip_prefix("limit_exceeded: ")?;
    let stopped = LimitKind::ALL
        .iter()
        .any(|kind| limit.starts_with(kind.reason()));
    (failure.exit == "code 0" && !stopped).then(|| {
        format!(
            "{producer} finished, but its output is over one of Trellis's limits: {limit}. This \
             run stored no type checker evidence. Text search and syntax still work. Please \
             report the limit at https://github.com/SquashMerge/trellis/issues"
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// #2123 review: Trellis can stop a producer over its memory limit in the moment it exits
    /// with 0. That is no word about its output.
    #[test]
    fn only_a_limit_on_the_import_says_that_the_producer_finished() {
        let failure = Failure {
            reason: None,
            exit: "code 0".into(),
            peak_rss_bytes: 0,
            stderr_lines: vec![],
            stdout_lines: vec![],
        };
        let note = |code: &str| import_limit_note("scip-java", code, &failure);
        for code in ["relationships", "candidate facts", "unit expansion"] {
            let note = note(&format!("limit_exceeded: {code}")).unwrap();
            assert!(note.contains(&format!("limits: {code}. ")), "{note}");
        }
        for code in [
            "limit_exceeded: producer memory",
            "limit_exceeded: producer memory over 1 MiB; raise it with --memory-mib",
            "limit_exceeded: producer artifact bytes",
            "timed_out",
        ] {
            assert_eq!(note(code), None, "{code}");
        }
    }
}
