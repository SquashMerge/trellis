//! Opt-in OpenTelemetry span export over OTLP/HTTP protobuf (#1442).
//!
//! Telemetry is off unless the standard environment names an OTLP endpoint
//! (`OTEL_EXPORTER_OTLP_TRACES_ENDPOINT` or `OTEL_EXPORTER_OTLP_ENDPOINT`). Off, no exporter,
//! HTTP client, thread or buffer exists, no connection is opened, and every [`Span`] is inert.
//! On, finished spans go to the SDK's batch processor: a bounded queue that drops spans when
//! full, exported from its own thread, so a down or slow collector never blocks the caller.
//! [`Telemetry`]'s drop flushes for at most [`SHUTDOWN_BOUND`].
//!
//! Content policy: spans carry fixed labels, codes, counts, sizes and timings only, never
//! source text, symbol names, queries, paths, tokens or error chains. The API enforces it:
//! names, keys and labels are `&'static str`, numbers are integers, and the only runtime
//! string, an outcome code, is kept only when it is a lowercase `snake_case` code.

use opentelemetry::{
    KeyValue,
    trace::{Span as _, SpanKind, Status, Tracer as _, TracerProvider as _},
};
use opentelemetry_http::{Bytes, HttpClient, HttpError, Request, Response};
use opentelemetry_sdk::{
    Resource,
    trace::{SdkTracer, SdkTracerProvider},
};
use serde_json::Value;
use std::{
    borrow::Cow,
    future::Future,
    pin::Pin,
    sync::OnceLock,
    time::{Duration, Instant, SystemTime},
};

/// How long shutdown waits for the last export before the process goes on without it. The
/// silent-collector test (`tests/daemon/telemetry.rs`) holds an export for an hour and checks
/// the process still exits before the hang backstop, so this, not the export timeout, bounds
/// the flush.
pub const SHUTDOWN_BOUND: Duration = Duration::from_secs(2);
/// The OTLP default export timeout, in milliseconds, when the environment sets none.
const DEFAULT_EXPORT_TIMEOUT_MS: u64 = 10_000;
/// The largest span queue (`OTEL_BSP_MAX_QUEUE_SIZE`) Trellis accepts: the SDK allocates it
/// up front.
const MAX_QUEUE: u64 = 65_536;
/// The longest delay or timeout, in milliseconds, Trellis accepts: one hour.
const MAX_MILLIS: u64 = 3_600_000;
/// The longest kept outcome code; a longer one reads `other`.
const CODE_BYTES: usize = 64;

static TRACER: OnceLock<SdkTracer> = OnceLock::new();

/// The Trellis process that exports, recorded as the `trellis.process` resource attribute.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Process {
    /// `trellis mcp`, the agent's stdio relay: one span per tool call.
    Mcp,
    /// The user-level daemon: index, import, Architecture and producer work.
    Daemon,
}

impl Process {
    fn label(self) -> &'static str {
        match self {
            Self::Mcp => "mcp",
            Self::Daemon => "daemon",
        }
    }
}

/// What the environment asks for.
#[derive(Debug, PartialEq, Eq)]
pub enum Config {
    Off,
    /// Export over HTTP/protobuf with `settings`, logging `note` first when there is one.
    On {
        note: Option<&'static str>,
        settings: Settings,
    },
    /// An endpoint is set with a setting Trellis cannot honour or an invalid value;
    /// telemetry stays off and this is logged.
    Unsupported(String),
}

/// The validated batch and timeout settings. The SDK never reads these variables itself:
/// a raw value could size an allocation, panic or spin its export thread.
#[derive(Debug, PartialEq, Eq)]
pub struct Settings {
    pub queue: usize,
    pub batch: usize,
    pub delay: Duration,
    pub export_timeout: Duration,
}

/// Validate the batch processor and export timeout variables: whole numbers from 1 to a
/// Trellis ceiling, with the batch no larger than the queue. The message names only the
/// variable, never its value.
fn settings(set: &impl Fn(&str) -> Option<String>) -> Result<Settings, String> {
    let number = |name: &str, default: u64, max: u64| match set(name) {
        None => Ok(default),
        Some(value) => match value.parse::<u64>() {
            Ok(number) if (1..=max).contains(&number) => Ok(number),
            _ => Err(format!(
                "telemetry: {name} must be a whole number from 1 to {max}; telemetry stays off"
            )),
        },
    };
    let queue = number("OTEL_BSP_MAX_QUEUE_SIZE", 2_048, MAX_QUEUE)?;
    let batch = number("OTEL_BSP_MAX_EXPORT_BATCH_SIZE", 512.min(queue), queue)?;
    let delay = number("OTEL_BSP_SCHEDULE_DELAY", 5_000, MAX_MILLIS)?;
    let general = number(
        "OTEL_EXPORTER_OTLP_TIMEOUT",
        DEFAULT_EXPORT_TIMEOUT_MS,
        MAX_MILLIS,
    )?;
    let export_timeout = number("OTEL_EXPORTER_OTLP_TRACES_TIMEOUT", general, MAX_MILLIS)?;
    Ok(Settings {
        queue: usize::try_from(queue).unwrap_or(usize::MAX),
        batch: usize::try_from(batch).unwrap_or(usize::MAX),
        delay: Duration::from_millis(delay),
        export_timeout: Duration::from_millis(export_timeout),
    })
}

/// Read the standard OpenTelemetry settings through `var`. Only an explicit endpoint turns
/// export on: headers, resource attributes or a protocol alone do not.
pub fn config(var: impl Fn(&str) -> Option<String>) -> Config {
    let set = |name: &str| {
        var(name)
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty())
    };
    if set("OTEL_SDK_DISABLED").is_some_and(|value| value.eq_ignore_ascii_case("true")) {
        return Config::Off;
    }
    if set("OTEL_EXPORTER_OTLP_TRACES_ENDPOINT").is_none()
        && set("OTEL_EXPORTER_OTLP_ENDPOINT").is_none()
    {
        return Config::Off;
    }
    if let Some(exporters) = set("OTEL_TRACES_EXPORTER") {
        let mut names = exporters.split(',').map(str::trim);
        if names.clone().all(|name| name == "none") {
            return Config::Off;
        }
        if !names.any(|name| name == "otlp") {
            return Config::Unsupported(
                "telemetry: OTEL_TRACES_EXPORTER names no otlp exporter; telemetry stays off"
                    .to_owned(),
            );
        }
    }
    let protocol =
        set("OTEL_EXPORTER_OTLP_TRACES_PROTOCOL").or_else(|| set("OTEL_EXPORTER_OTLP_PROTOCOL"));
    let note = match protocol.as_deref() {
        None | Some("http/protobuf") => None,
        Some("http/json") => Some(
            "telemetry: http/json is not supported; exporting http/protobuf, which every \
             OTLP/HTTP collector accepts",
        ),
        Some(_) => {
            return Config::Unsupported(
                "telemetry: only the http/protobuf OTLP protocol is supported; telemetry stays \
                 off"
                .to_owned(),
            );
        }
    };
    match settings(&set) {
        Ok(settings) => Config::On { note, settings },
        Err(why) => Config::Unsupported(why),
    }
}

/// The running exporter. Dropping it flushes, bounded by [`SHUTDOWN_BOUND`].
pub struct Telemetry {
    provider: Option<SdkTracerProvider>,
}

impl Drop for Telemetry {
    fn drop(&mut self) {
        if let Some(provider) = self.provider.take() {
            shutdown(provider, spawn_named);
        }
    }
}

/// Flush and drop `provider` off the runtime, like every other step that can drop the
/// blocking client. Never panics: a refused thread or a panic in it is logged, and the
/// process goes on. An unreachable collector costs at most [`SHUTDOWN_BOUND`].
fn shutdown(
    provider: SdkTracerProvider,
    spawn: impl FnOnce(
        std::thread::Builder,
        Box<dyn FnOnce() + Send>,
    ) -> std::io::Result<std::thread::JoinHandle<()>>,
) {
    let flushed = off_runtime(spawn, move || {
        let _ = provider.shutdown_with_timeout(SHUTDOWN_BOUND);
        drop(provider);
    });
    if let Err(error) = flushed {
        use std::io::Write;
        let _ = writeln!(std::io::stderr(), "telemetry: shutdown skipped ({error})");
    }
}

/// The production spawn: a named plain thread; tests inject a refusal or a panic.
fn spawn_named<T: Send + 'static>(
    builder: std::thread::Builder,
    work: Box<dyn FnOnce() -> T + Send>,
) -> std::io::Result<std::thread::JoinHandle<T>> {
    builder.spawn(work)
}

/// Why work meant for a plain thread did not finish there.
#[derive(Debug)]
enum OffRuntime {
    /// The OS refused the thread.
    Spawn(std::io::Error),
    /// The work panicked; the panic stays on that thread.
    Panicked,
}

impl std::fmt::Display for OffRuntime {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Spawn(error) => write!(f, "no telemetry thread: {error}"),
            Self::Panicked => f.write_str("the telemetry thread panicked"),
        }
    }
}

/// Run `work` on a plain thread, outside any async runtime, and return its result. The
/// daemon's and `trellis mcp`'s main thread runs inside one, and reqwest's blocking client
/// must be neither built nor dropped there. A refused thread or a panic in `work` is an
/// error, never a panic here.
fn off_runtime<T: Send + 'static>(
    spawn: impl FnOnce(
        std::thread::Builder,
        Box<dyn FnOnce() -> T + Send>,
    ) -> std::io::Result<std::thread::JoinHandle<T>>,
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T, OffRuntime> {
    let builder = std::thread::Builder::new().name("trellis-telemetry".to_owned());
    spawn(builder, Box::new(work))
        .map_err(OffRuntime::Spawn)?
        .join()
        .map_err(|_| OffRuntime::Panicked)
}

/// Start exporting for `process` if the environment asks for it. Configuration problems
/// are logged and leave telemetry off; they never fail the process.
pub fn init(process: Process) -> Option<Telemetry> {
    match config(|name| std::env::var(name).ok()) {
        Config::Off => None,
        Config::Unsupported(why) => {
            tracing::warn!(target: "trellis::telemetry", "{why}");
            None
        }
        Config::On { note, settings } => {
            if let Some(note) = note {
                tracing::warn!(target: "trellis::telemetry", "{note}");
            }
            match start(process, settings, spawn_named) {
                Ok(telemetry) => Some(telemetry),
                Err(why) => {
                    tracing::warn!(target: "trellis::telemetry", "{why}");
                    None
                }
            }
        }
    }
}

/// Build the exporter off the runtime: the whole construction, and a failure's cleanup of
/// the client it built, runs on its own thread. A refused thread, a construction error or a
/// panic in construction (the SDK `expect`s its own export thread) is the warning to log.
fn start(
    process: Process,
    settings: Settings,
    spawn: impl FnOnce(
        std::thread::Builder,
        Box<dyn FnOnce() -> anyhow::Result<SdkTracerProvider> + Send>,
    )
        -> std::io::Result<std::thread::JoinHandle<anyhow::Result<SdkTracerProvider>>>,
) -> Result<Telemetry, String> {
    match off_runtime(spawn, move || build(process, &settings)) {
        Ok(Ok(provider)) => Ok(Telemetry {
            provider: Some(provider),
        }),
        Ok(Err(error)) => Err(format!(
            "telemetry: exporter not started ({error}); telemetry stays off"
        )),
        Err(error) => Err(format!(
            "telemetry: exporter not started ({error}); telemetry stays off"
        )),
    }
}

fn build(process: Process, settings: &Settings) -> anyhow::Result<SdkTracerProvider> {
    use opentelemetry_otlp::{WithExportConfig, WithHttpConfig};
    use opentelemetry_sdk::trace::{BatchConfigBuilder, BatchSpanProcessor};
    let client = BlockingClient::new(settings.export_timeout)?;
    let exporter = opentelemetry_otlp::SpanExporter::builder()
        .with_http()
        .with_protocol(opentelemetry_otlp::Protocol::HttpBinary)
        .with_timeout(settings.export_timeout)
        .with_http_client(client)
        .build()?;
    // Every value is set from the validated settings, overriding the SDK's own reading.
    let batch = BatchConfigBuilder::default()
        .with_max_queue_size(settings.queue)
        .with_max_export_batch_size(settings.batch)
        .with_scheduled_delay(settings.delay)
        .build();
    let processor = BatchSpanProcessor::builder(exporter)
        .with_batch_config(batch)
        .build();
    // The SDK's detectors add `OTEL_RESOURCE_ATTRIBUTES` and its own telemetry.sdk.*; the
    // service name is always Trellis's, even under an agent's `OTEL_SERVICE_NAME`.
    let resource = Resource::builder()
        .with_service_name("trellis")
        .with_attributes([
            KeyValue::new("service.version", env!("CARGO_PKG_VERSION")),
            KeyValue::new("trellis.process", process.label()),
        ])
        .build();
    let provider = SdkTracerProvider::builder()
        .with_span_processor(processor)
        .with_resource(resource)
        .build();
    let _ = TRACER.set(provider.tracer("trellis"));
    Ok(provider)
}

/// The OTLP exporter's HTTP client: the reqwest client Trellis already links, blocking, so
/// it runs on the batch processor's own thread with no async runtime.
#[derive(Debug)]
struct BlockingClient(reqwest::blocking::Client);

impl BlockingClient {
    /// Build the client. Call it only off an async runtime ([`off_runtime`]): a blocking
    /// client can be neither built nor dropped inside one.
    fn new(timeout: Duration) -> anyhow::Result<Self> {
        // Never follow a redirect: it would repost the spans and the configured headers,
        // such as an ingest token, to another origin.
        let client = reqwest::blocking::Client::builder()
            .timeout(timeout)
            .redirect(reqwest::redirect::Policy::none())
            .build()?;
        Ok(Self(client))
    }

    fn send(&self, request: Request<Bytes>) -> Result<Response<Bytes>, HttpError> {
        let mut response = self
            .0
            .execute(reqwest::blocking::Request::try_from(request)?)?;
        let mut built = Response::builder().status(response.status());
        if let Some(headers) = built.headers_mut() {
            *headers = std::mem::take(response.headers_mut());
        }
        // A collector answers with an empty or small status body; never hold a large one.
        let mut body = Vec::new();
        std::io::Read::read_to_end(&mut std::io::Read::take(&mut response, 1 << 20), &mut body)?;
        Ok(built.body(Bytes::from(body))?)
    }
}

impl HttpClient for BlockingClient {
    fn send_bytes<'life0, 'async_trait>(
        &'life0 self,
        request: Request<Bytes>,
    ) -> Pin<Box<dyn Future<Output = Result<Response<Bytes>, HttpError>> + Send + 'async_trait>>
    where
        'life0: 'async_trait,
        Self: 'async_trait,
    {
        Box::pin(async move { self.send(request) })
    }
}

/// Whether spans are exported in this process.
pub fn enabled() -> bool {
    TRACER.get().is_some()
}

/// One unit of work. Inert when telemetry is off; ends when dropped. A span whose outcome
/// was never set ends as `interrupted`.
pub struct Span {
    inner: Option<opentelemetry_sdk::trace::Span>,
    outcome: bool,
}

impl Span {
    /// Start a span named `name` now.
    pub fn start(name: &'static str) -> Self {
        Self {
            inner: TRACER.get().map(|tracer| tracer.start(name)),
            outcome: false,
        }
    }

    /// Start a server span named from fixed parts, at an earlier instant.
    fn start_at(name: Cow<'static, str>, started: Instant) -> Self {
        Self {
            inner: TRACER.get().map(|tracer| {
                let start = SystemTime::now()
                    .checked_sub(started.elapsed())
                    .unwrap_or_else(SystemTime::now);
                tracer
                    .span_builder(name)
                    .with_kind(SpanKind::Server)
                    .with_start_time(start)
                    .start(tracer)
            }),
            outcome: false,
        }
    }

    fn set(&mut self, value: KeyValue) {
        if let Some(span) = &mut self.inner {
            span.set_attribute(value);
        }
    }

    /// A fixed label.
    pub fn label(&mut self, key: &'static str, value: &'static str) {
        self.set(KeyValue::new(key, value));
    }

    /// A count or size.
    pub fn count(&mut self, key: &'static str, value: u64) {
        self.set(KeyValue::new(key, i64::try_from(value).unwrap_or(i64::MAX)));
    }

    pub fn flag(&mut self, key: &'static str, value: bool) {
        self.set(KeyValue::new(key, value));
    }

    /// The outcome: `ok`, or a failure's typed code, which also marks the span an error.
    /// A code that is not lowercase `snake_case` is recorded as `other`.
    pub fn outcome(&mut self, code: &str) {
        self.outcome = true;
        let Some(span) = &mut self.inner else {
            return;
        };
        let code = outcome_code(code);
        span.set_attribute(KeyValue::new("trellis.outcome", code.clone()));
        if code != "ok" {
            span.set_attribute(KeyValue::new("error.type", code.clone()));
            span.set_status(Status::error(code));
        }
    }
}

impl Drop for Span {
    fn drop(&mut self) {
        if !self.outcome {
            self.outcome("interrupted");
        }
        if let Some(mut span) = self.inner.take() {
            span.end();
        }
    }
}

/// `code` when it is a lowercase `snake_case` code of at most 64 bytes, else `other`.
pub fn outcome_code(code: &str) -> String {
    let mut bytes = code.bytes();
    let valid = code.len() <= CODE_BYTES
        && bytes.next().is_some_and(|first| first.is_ascii_lowercase())
        && bytes.all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_');
    if valid { code } else { "other" }.to_owned()
}

/// One MCP call the relay accepted, traced from its acceptance to the outcome it writes.
pub struct McpCall {
    method: &'static str,
    target: &'static str,
    accepted: Instant,
}

impl McpCall {
    /// Trace a `tools/call` or `prompts/get` of the catalog name `target` (`unknown` for a
    /// name outside the catalog), or nothing when telemetry is off.
    pub fn start(method: &'static str, target: &'static str, accepted: Instant) -> Option<Self> {
        enabled().then_some(Self {
            method,
            target,
            accepted,
        })
    }

    fn span(&self) -> Span {
        let mut span = Span::start_at(
            format!("{} {}", self.method, self.target).into(),
            self.accepted,
        );
        span.label("mcp.method.name", self.method);
        span.label(
            if self.method == "prompts/get" {
                "gen_ai.prompt.name"
            } else {
                "gen_ai.tool.name"
            },
            self.target,
        );
        span
    }

    /// The call answered with the MCP line `line`.
    pub fn answered_line(self, line: &[u8]) {
        let parsed = serde_json::from_slice::<Value>(line).ok();
        self.answered(line.len(), parsed.as_ref());
    }

    /// The call answered with `response`.
    pub fn answered_value(self, response: &Value) {
        let bytes = serde_json::to_vec(response).map_or(0, |line| line.len());
        self.answered(bytes, Some(response));
    }

    fn answered(self, bytes: usize, response: Option<&Value>) {
        let mut span = self.span();
        span.count("trellis.mcp.response_bytes", bytes as u64);
        let summary = response.map(McpSummary::of).unwrap_or_default();
        span.label("trellis.mcp.freshness", summary.freshness);
        if let Some(partial) = summary.partial {
            span.flag("trellis.mcp.partial", partial);
        }
        if let Some(truncated) = summary.truncated {
            span.flag("trellis.mcp.truncated", truncated);
        }
        span.outcome(&summary.outcome);
    }

    /// End of input cancelled the call before it was answered.
    pub fn cancelled(self) {
        self.span().outcome("cancelled");
    }
}

/// What a tool result says about itself, in fixed labels.
#[derive(Debug, PartialEq, Eq)]
pub struct McpSummary {
    /// `ok`, the failure's typed code, `rpc_error`, or `tool_error`.
    pub outcome: String,
    /// `catchingUp`, `stale`, `possiblyStale`, `fresh` or `none`.
    pub freshness: &'static str,
    pub partial: Option<bool>,
    pub truncated: Option<bool>,
}

impl Default for McpSummary {
    fn default() -> Self {
        Self {
            outcome: "other".to_owned(),
            freshness: "none",
            partial: None,
            truncated: None,
        }
    }
}

impl McpSummary {
    /// Summarize one JSON-RPC response. The freshness is the envelope's `catchingUp`, else the
    /// worst `freshness` any evidence in it carries, else `fresh` when it answered from a
    /// published index basis, else `none`.
    pub fn of(response: &Value) -> Self {
        if let Some(error) = response.get("error") {
            return Self {
                outcome: error
                    .pointer("/data/code")
                    .and_then(Value::as_str)
                    .map_or_else(|| "rpc_error".to_owned(), outcome_code),
                ..Self::default()
            };
        }
        let result = response.get("result");
        let tool_error = result
            .and_then(|result| result.get("isError"))
            .and_then(Value::as_bool)
            == Some(true);
        let Some(envelope) = result.and_then(|result| result.get("structuredContent")) else {
            return Self {
                outcome: if tool_error { "tool_error" } else { "ok" }.to_owned(),
                ..Self::default()
            };
        };
        let outcome = match envelope.pointer("/error/code").and_then(Value::as_str) {
            Some(code) => outcome_code(code),
            None if tool_error => "tool_error".to_owned(),
            None => "ok".to_owned(),
        };
        let freshness = if envelope.get("catchingUp").and_then(Value::as_bool) == Some(true) {
            "catchingUp"
        } else {
            match worst_freshness(envelope) {
                Some(worst) => worst,
                // Explore calls it `basis`; search and show `evidenceBasis`.
                None if ["basis", "evidenceBasis"]
                    .iter()
                    .any(|field| envelope.get(*field).is_some_and(|basis| !basis.is_null())) =>
                {
                    "fresh"
                }
                None => "none",
            }
        };
        Self {
            outcome,
            freshness,
            partial: envelope.get("partial").and_then(Value::as_bool),
            truncated: envelope.get("truncated").and_then(Value::as_bool),
        }
    }
}

/// The worst evidence `freshness` anywhere under `value`: `stale`, then `possiblyStale`.
fn worst_freshness(value: &Value) -> Option<&'static str> {
    fn walk(value: &Value, worst: &mut u8) {
        match value {
            Value::Object(object) => {
                for (key, child) in object {
                    if key == "freshness" {
                        *worst = (*worst).max(match child.as_str() {
                            Some("stale") => 2,
                            Some("possiblyStale") => 1,
                            _ => 0,
                        });
                    }
                    walk(child, worst);
                }
            }
            Value::Array(items) => items.iter().for_each(|item| walk(item, worst)),
            _ => {}
        }
    }
    let mut worst = 0;
    walk(value, &mut worst);
    match worst {
        2 => Some("stale"),
        1 => Some("possiblyStale"),
        _ => None,
    }
}

/// Test support: when `TRELLIS_TEST_TELEMETRY_REPORT_DIR` is set, write whether this process
/// built an exporter and how many non-listening IPv4/IPv6 sockets it holds, as
/// `<dir>/<process>-<pid>.json`.
#[cfg(feature = "test-support")]
pub fn report_for_tests(process: Process) {
    let Some(dir) = std::env::var_os("TRELLIS_TEST_TELEMETRY_REPORT_DIR") else {
        return;
    };
    let report = serde_json::json!({"exporter": enabled(), "inetSockets": inet_sockets()});
    let path =
        std::path::Path::new(&dir).join(format!("{}-{}.json", process.label(), std::process::id()));
    let _ = std::fs::write(path, report.to_string());
}

#[cfg(feature = "test-support")]
fn inet_sockets() -> usize {
    (0..4096)
        .filter(|&fd| {
            // SAFETY: getsockname and getsockopt only write into the sized buffers given.
            unsafe {
                let mut address: libc::sockaddr_storage = std::mem::zeroed();
                let mut length = std::mem::size_of::<libc::sockaddr_storage>() as libc::socklen_t;
                if libc::getsockname(fd, (&raw mut address).cast(), &mut length) != 0 {
                    return false;
                }
                let family = i32::from(address.ss_family);
                if family != libc::AF_INET && family != libc::AF_INET6 {
                    return false;
                }
                let mut listening: libc::c_int = 0;
                let mut size = std::mem::size_of::<libc::c_int>() as libc::socklen_t;
                libc::getsockopt(
                    fd,
                    libc::SOL_SOCKET,
                    libc::SO_ACCEPTCONN,
                    (&raw mut listening).cast(),
                    &mut size,
                ) != 0
                    || listening == 0
            }
        })
        .count()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn env(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let pairs: Vec<(String, String)> = pairs
            .iter()
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
            .collect();
        move |name| {
            pairs
                .iter()
                .find(|(key, _)| key == name)
                .map(|(_, value)| value.clone())
        }
    }

    #[test]
    fn only_an_explicit_endpoint_turns_export_on() {
        assert_eq!(config(env(&[])), Config::Off);
        // Headers, resource attributes or a protocol alone are not an opt-in.
        assert_eq!(
            config(env(&[
                ("OTEL_EXPORTER_OTLP_HEADERS", "authorization=Bearer x"),
                ("OTEL_RESOURCE_ATTRIBUTES", "task=1"),
                ("OTEL_EXPORTER_OTLP_PROTOCOL", "http/protobuf"),
            ])),
            Config::Off
        );
        assert_eq!(
            config(env(&[("OTEL_EXPORTER_OTLP_ENDPOINT", "  ")])),
            Config::Off
        );
        for name in [
            "OTEL_EXPORTER_OTLP_ENDPOINT",
            "OTEL_EXPORTER_OTLP_TRACES_ENDPOINT",
        ] {
            assert!(matches!(
                config(env(&[(name, "http://127.0.0.1:4318")])),
                Config::On { note: None, .. }
            ));
        }
    }

    #[test]
    fn the_standard_switches_keep_export_off() {
        let endpoint = ("OTEL_EXPORTER_OTLP_ENDPOINT", "http://127.0.0.1:4318");
        assert_eq!(
            config(env(&[endpoint, ("OTEL_SDK_DISABLED", "TRUE")])),
            Config::Off
        );
        assert_eq!(
            config(env(&[endpoint, ("OTEL_TRACES_EXPORTER", "none")])),
            Config::Off
        );
        assert!(matches!(
            config(env(&[endpoint, ("OTEL_TRACES_EXPORTER", "console")])),
            Config::Unsupported(_)
        ));
        assert!(matches!(
            config(env(&[endpoint, ("OTEL_TRACES_EXPORTER", "otlp,console")])),
            Config::On { note: None, .. }
        ));
    }

    #[test]
    fn only_http_protobuf_is_exported() {
        let endpoint = ("OTEL_EXPORTER_OTLP_ENDPOINT", "http://127.0.0.1:4318");
        assert!(matches!(
            config(env(&[endpoint, ("OTEL_EXPORTER_OTLP_PROTOCOL", "grpc")])),
            Config::Unsupported(_)
        ));
        assert!(matches!(
            config(env(&[
                endpoint,
                ("OTEL_EXPORTER_OTLP_PROTOCOL", "http/json")
            ])),
            Config::On { note: Some(_), .. }
        ));
        // The signal-specific protocol wins over the general one.
        assert!(matches!(
            config(env(&[
                endpoint,
                ("OTEL_EXPORTER_OTLP_PROTOCOL", "grpc"),
                ("OTEL_EXPORTER_OTLP_TRACES_PROTOCOL", "http/protobuf"),
            ])),
            Config::On { note: None, .. }
        ));
    }

    fn on(pairs: &[(&str, &str)]) -> Settings {
        let mut all = vec![("OTEL_EXPORTER_OTLP_ENDPOINT", "http://127.0.0.1:4318")];
        all.extend_from_slice(pairs);
        match config(env(&all)) {
            Config::On { settings, .. } => settings,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn batch_and_timeout_settings_default_and_read_milliseconds() {
        assert_eq!(
            on(&[]),
            Settings {
                queue: 2_048,
                batch: 512,
                delay: Duration::from_secs(5),
                export_timeout: Duration::from_secs(10),
            }
        );
        let settings = on(&[
            ("OTEL_BSP_MAX_QUEUE_SIZE", "64"),
            ("OTEL_BSP_SCHEDULE_DELAY", "20"),
            ("OTEL_EXPORTER_OTLP_TIMEOUT", "250"),
        ]);
        // A queue below the default batch caps the default batch at the queue.
        assert_eq!((settings.queue, settings.batch), (64, 64));
        assert_eq!(settings.delay, Duration::from_millis(20));
        assert_eq!(settings.export_timeout, Duration::from_millis(250));
        // The signal-specific timeout wins over the general one.
        assert_eq!(
            on(&[
                ("OTEL_EXPORTER_OTLP_TIMEOUT", "250"),
                ("OTEL_EXPORTER_OTLP_TRACES_TIMEOUT", "40"),
            ])
            .export_timeout,
            Duration::from_millis(40)
        );
    }

    #[test]
    fn invalid_batch_or_timeout_settings_keep_telemetry_off() {
        let endpoint = ("OTEL_EXPORTER_OTLP_ENDPOINT", "http://127.0.0.1:4318");
        for (name, value) in [
            // Zero, negative, not a number, or past Trellis's ceiling.
            ("OTEL_BSP_MAX_QUEUE_SIZE", "0"),
            ("OTEL_BSP_MAX_QUEUE_SIZE", "-1"),
            ("OTEL_BSP_MAX_QUEUE_SIZE", "2k"),
            ("OTEL_BSP_MAX_QUEUE_SIZE", "65537"),
            ("OTEL_BSP_MAX_QUEUE_SIZE", "18446744073709551616"),
            ("OTEL_BSP_MAX_EXPORT_BATCH_SIZE", "0"),
            // Larger than the default queue.
            ("OTEL_BSP_MAX_EXPORT_BATCH_SIZE", "4096"),
            ("OTEL_BSP_SCHEDULE_DELAY", "0"),
            ("OTEL_BSP_SCHEDULE_DELAY", "1.5"),
            ("OTEL_BSP_SCHEDULE_DELAY", "3600001"),
            ("OTEL_EXPORTER_OTLP_TIMEOUT", "0"),
            ("OTEL_EXPORTER_OTLP_TIMEOUT", "99999999999999"),
            ("OTEL_EXPORTER_OTLP_TRACES_TIMEOUT", "-5"),
        ] {
            match config(env(&[endpoint, (name, value)])) {
                Config::Unsupported(why) => {
                    // The message names the variable and its range, never the value.
                    let prefix = format!("telemetry: {name} must be a whole number from 1 to ");
                    let max = why
                        .strip_prefix(&prefix)
                        .and_then(|rest| rest.strip_suffix("; telemetry stays off"));
                    assert!(max.is_some_and(|max| max.parse::<u64>().is_ok()), "{why}");
                }
                other => panic!("{name}={value} gave {other:?}"),
            }
        }
        // A batch larger than its own queue.
        assert!(matches!(
            config(env(&[
                endpoint,
                ("OTEL_BSP_MAX_QUEUE_SIZE", "8"),
                ("OTEL_BSP_MAX_EXPORT_BATCH_SIZE", "9"),
            ])),
            Config::Unsupported(_)
        ));
    }

    #[test]
    fn the_exporter_client_never_follows_a_redirect() {
        use std::io::{BufRead, BufReader, Read, Write};
        let second = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        second.set_nonblocking(true).unwrap();
        let first = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let first_url = format!("http://{}/v1/traces", first.local_addr().unwrap());
        let location = format!("http://{}/v1/traces", second.local_addr().unwrap());
        first.set_nonblocking(true).unwrap();
        let collector = std::thread::spawn(move || {
            let mut accepted = None;
            crate::testing::wait_until("the client connected", || {
                accepted = first.accept().ok().map(|(stream, _)| stream);
                accepted.is_some()
            });
            let stream = accepted.unwrap();
            stream.set_nonblocking(false).unwrap();
            stream
                .set_read_timeout(Some(crate::testing::HANG_BACKSTOP))
                .unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut length = 0;
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                let line = line.trim_end().to_ascii_lowercase();
                if line.is_empty() {
                    break;
                }
                if let Some(value) = line.strip_prefix("content-length:") {
                    length = value.trim().parse().unwrap();
                }
            }
            let mut body = vec![0; length];
            reader.read_exact(&mut body).unwrap();
            (&stream)
                .write_all(
                    format!(
                        "HTTP/1.1 307 Temporary Redirect\r\nlocation: {location}\r\n\
                         content-length: 0\r\n\r\n"
                    )
                    .as_bytes(),
                )
                .unwrap();
        });
        let client = BlockingClient::new(Duration::from_secs(10)).unwrap();
        let request = Request::post(first_url)
            .header("x-ingest-token", "dummy-ingest-token")
            .body(Bytes::from_static(b"spans"))
            .unwrap();
        let response = client.send(request).unwrap();
        collector.join().unwrap();
        assert_eq!(response.status().as_u16(), 307);
        // The send returned without following: nothing ever connected to the target.
        assert!(
            matches!(second.accept(), Err(error) if error.kind() == std::io::ErrorKind::WouldBlock),
            "the redirect reached the second endpoint"
        );
    }

    #[test]
    fn only_snake_case_codes_are_kept() {
        assert_eq!(outcome_code("index_not_ready"), "index_not_ready");
        for leaked in [
            "",
            "Index",
            "/Users/someone/checkout",
            "root_changed: /tmp/x",
            "symbolName",
            "deadline exceeded",
            &"a".repeat(65),
        ] {
            assert_eq!(outcome_code(leaked), "other", "{leaked}");
        }
    }

    #[test]
    fn summaries_use_fixed_labels() {
        let ok = json!({"jsonrpc":"2.0","id":1,"result":{"structuredContent":{
            "catchingUp":false,"partial":true,"truncated":false,
            "evidenceBasis":{"indexGeneration":"g","indexRevision":1},
            "data":{"hits":[{"evidence":{"freshness":"fresh"}}]}}}});
        assert_eq!(
            McpSummary::of(&ok),
            McpSummary {
                outcome: "ok".to_owned(),
                freshness: "fresh",
                partial: Some(true),
                truncated: Some(false),
            }
        );
        // Explore names its basis `basis`.
        let explored = json!({"result":{"structuredContent":{"catchingUp":false,
            "basis":{"indexGeneration":"g","indexRevision":1},"data":{}}}});
        assert_eq!(McpSummary::of(&explored).freshness, "fresh");
        let stale = json!({"result":{"structuredContent":{"catchingUp":false,"data":[
            {"freshness":"possiblyStale"},{"nested":{"freshness":"stale"}}]}}});
        assert_eq!(McpSummary::of(&stale).freshness, "stale");
        let possibly =
            json!({"result":{"structuredContent":{"data":[{"freshness":"possiblyStale"}]}}});
        assert_eq!(McpSummary::of(&possibly).freshness, "possiblyStale");
        let catching_up = json!({"result":{"structuredContent":{"catchingUp":true,
            "data":[{"freshness":"stale"}]}}});
        assert_eq!(McpSummary::of(&catching_up).freshness, "catchingUp");
        let failed = json!({"result":{"isError":true,"structuredContent":{
            "error":{"code":"index_not_ready","message":"/private/path"},"evidenceBasis":null}}});
        let summary = McpSummary::of(&failed);
        assert_eq!(
            (summary.outcome.as_str(), summary.freshness),
            ("index_not_ready", "none")
        );
        let rpc = json!({"error":{"code":-32000,"data":{"code":"too_many_requests"}}});
        assert_eq!(McpSummary::of(&rpc).outcome, "too_many_requests");
        let bare_rpc = json!({"error":{"code":-32601,"message":"Method not found"}});
        assert_eq!(McpSummary::of(&bare_rpc).outcome, "rpc_error");
        let prompt = json!({"result":{"messages":[]}});
        assert_eq!(McpSummary::of(&prompt).outcome, "ok");
    }

    fn settings_for_tests() -> Settings {
        on(&[])
    }

    #[test]
    fn a_refused_construction_thread_leaves_telemetry_off_with_a_warning() {
        let started = start(Process::Mcp, settings_for_tests(), |_, _| {
            Err(std::io::Error::other("no threads left"))
        });
        let why = started.err().expect("telemetry stays off");
        assert!(
            why.starts_with("telemetry: exporter not started (no telemetry thread: "),
            "{why}"
        );
        assert!(!enabled());
    }

    #[test]
    fn a_panic_during_construction_leaves_telemetry_off_with_a_warning() {
        let started = start(Process::Mcp, settings_for_tests(), |builder, _| {
            builder.spawn(|| panic!("injected construction panic"))
        });
        let why = started.err().expect("telemetry stays off");
        assert!(why.contains("the telemetry thread panicked"), "{why}");
        assert!(!enabled());
        // The process goes on: the panic stayed on its own thread.
        assert_eq!(
            off_runtime(spawn_named, || 7).expect("a later thread runs"),
            7
        );
    }

    #[test]
    fn a_failed_shutdown_thread_never_panics() {
        let provider = SdkTracerProvider::builder().build();
        shutdown(provider, |_, _| {
            Err(std::io::Error::other("no threads left"))
        });
        let provider = SdkTracerProvider::builder().build();
        shutdown(provider, |builder, _| {
            builder.spawn(|| panic!("injected shutdown panic"))
        });
        // And the real path flushes and drops a provider on its own thread.
        drop(Telemetry {
            provider: Some(SdkTracerProvider::builder().build()),
        });
    }

    #[test]
    fn spans_are_inert_without_an_exporter() {
        assert!(!enabled());
        assert!(McpCall::start("tools/call", "trellis_find_symbols", Instant::now()).is_none());
        let mut span = Span::start("trellis.index");
        span.label("trellis.trigger", "request");
        span.count("trellis.count", 1);
        span.outcome("ok");
        assert!(span.inner.is_none());
    }
}
