# Telemetry: exporting spans to an OTLP collector

Trellis can export OpenTelemetry trace spans for its own MCP and daemon work over **OTLP/HTTP protobuf** to any OTLP/HTTP collector, such as [SquashMerge Glasshouse](https://github.com/SquashMerge/glasshouse), the OpenTelemetry Collector, or Jaeger (#1442).

**Off by default.** When neither `OTEL_EXPORTER_OTLP_ENDPOINT` nor `OTEL_EXPORTER_OTLP_TRACES_ENDPOINT` is set, Trellis builds no exporter, opens no connection, starts no thread, and allocates no buffer.

## Enable export

Set standard OpenTelemetry environment variables on the process that should export (there is no `[telemetry]` section in `config.toml`, so each run can supply its own resource attributes):

| Variable | Meaning and bounds |
| --- | --- |
| `OTEL_EXPORTER_OTLP_ENDPOINT` | Base collector URL; Trellis posts to `<base>/v1/traces`. Setting this or `OTEL_EXPORTER_OTLP_TRACES_ENDPOINT` enables export. |
| `OTEL_EXPORTER_OTLP_TRACES_ENDPOINT` | Full traces URL used as-is; overrides `OTEL_EXPORTER_OTLP_ENDPOINT`. |
| `OTEL_EXPORTER_OTLP_HEADERS` | Request headers (`key=value,key=value`), such as authorization headers. |
| `OTEL_RESOURCE_ATTRIBUTES` | Extra resource attributes (`key=value,key=value`), such as `benchmark.task=t17,benchmark.arm=trellis`. |
| `OTEL_EXPORTER_OTLP_PROTOCOL`, `OTEL_EXPORTER_OTLP_TRACES_PROTOCOL` | `http/protobuf` (default). The traces variable wins when both are set. `http/json` logs a warning and still exports `http/protobuf`. `grpc` (or any other value) logs a warning and leaves telemetry off. |
| `OTEL_EXPORTER_OTLP_COMPRESSION` | Set to `gzip` to compress exports. |
| `OTEL_EXPORTER_OTLP_TIMEOUT`, `OTEL_EXPORTER_OTLP_TRACES_TIMEOUT` | Export timeout in ms; the traces variable wins. Default `10000`, range `1`–`3600000`. |
| `OTEL_BSP_MAX_QUEUE_SIZE` | Max queued spans. Default `2048`, range `1`–`65536`. |
| `OTEL_BSP_MAX_EXPORT_BATCH_SIZE` | Max spans per export. Default `512`, or the queue size if smaller. Range `1`–queue size; a larger value is invalid. |
| `OTEL_BSP_SCHEDULE_DELAY` | Delay between exports in ms. Default `5000`, range `1`–`3600000`. |
| `OTEL_SDK_DISABLED`, `OTEL_TRACES_EXPORTER` | `OTEL_SDK_DISABLED=true` or `OTEL_TRACES_EXPORTER=none` disables export. If `OTEL_TRACES_EXPORTER` is set, it must include `otlp` or telemetry stays off. |

Headers, resource attributes, or protocol variables alone do not enable export. Invalid numeric values (non-integers, `0`, or above ceiling) log a warning naming only the variable and leave telemetry off; Trellis continues running normally.

### Which process exports

- **`trellis mcp`** exports one span per tool or prompt call using the environment configured in the MCP client.
- **`trellis daemon`** exports index, semantic-import, Architecture-build, and producer spans using the environment present when the daemon started. A client that auto-starts the daemon passes its environment; an already-running daemon keeps its existing environment, so run `trellis daemon stop` before changing daemon endpoints or attributes.

### Example: Glasshouse or OpenTelemetry Collector

Add `env` to the server entry in `.mcp.json` (for an OpenTelemetry Collector, point `OTEL_EXPORTER_OTLP_ENDPOINT` at port `4318`):

```json
{
  "mcpServers": {
    "trellis": {
      "command": "/absolute/path/to/trellis",
      "args": ["mcp", "--workspace", "/absolute/path/to/repo"],
      "env": {
        "OTEL_EXPORTER_OTLP_ENDPOINT": "http://localhost:3000",
        "OTEL_EXPORTER_OTLP_HEADERS": "authorization=Bearer <ingest token>,x-glasshouse-project-id=<project id>",
        "OTEL_RESOURCE_ATTRIBUTES": "benchmark.task=t17,benchmark.arm=trellis,benchmark.repetition=3"
      }
    }
  }
}
```

## Exported spans and privacy guarantee

**Trellis never exports repository content or secrets.** It does send the resource attributes you set yourself. Spans carry only fixed labels, lowercase `snake_case` outcome codes (at most 64 bytes; anything else becomes `other`), counts, byte sizes, and timings — never source text, symbol names, queries, file paths, tokens, or error chains.

Every span carries resource attributes `service.name=trellis` (even when `OTEL_SERVICE_NAME` is set for an agent), `service.version`, `trellis.process` (`mcp` or `daemon`), `telemetry.sdk.*`, and your `OTEL_RESOURCE_ATTRIBUTES`. Every span sets `trellis.outcome` (`ok`, or a typed failure code also recorded as `error.type` and span error status).

| Span name | Process | Attributes |
| --- | --- | --- |
| `tools/call <tool>` or `prompts/get <prompt>` | `mcp` | `mcp.method.name`, `gen_ai.tool.name` (for `tools/call`) or `gen_ai.prompt.name` (for `prompts/get`), either one `unknown` for a name outside the catalog, `trellis.mcp.response_bytes`, `trellis.mcp.freshness` (`catchingUp`, `stale`, `possiblyStale`, `fresh`, `none`), `trellis.mcp.partial`, `trellis.mcp.truncated`. Timed from request arrival to relay write. |
| `trellis.index` | `daemon` | `trellis.trigger`: `startup` (a checkout's activation, which builds a new checkout's first index), `rebuild`, `request` (a queued index), `watcher`, or `periodic`, `trellis.index.mode` (`local`, `full` or `unchanged`; `changed` when a watcher's attempt ended before it chose between `local` and `full`). When a change stopped a watcher's attempt (outcome `cutoff_changed`), the kind of the first one: `trellis.index.stopped_by` (`source`, `input`, `ignore_file`, `left_out_folder`, `unindexed_file`, `lost_events`, `watcher_error` or `other`) and `trellis.index.stopped_change` (`created`, `removed`, `renamed`, `edited` or `other`). |
| `trellis.semantic_import` | `daemon` | `trellis.trigger` (`request`). |
| `trellis.architecture.build` | `daemon` | `trellis.architecture.path` (`full` or `incremental`), plus dirty, patched, and reused document counts on incremental builds. |
| `trellis.producer.run` | `daemon` | `trellis.producer`, `trellis.producer.trust_profile`, `trellis.producer.origin` (`manual` or `auto`), `trellis.producer.result`. |

## Failure behavior

- **Non-blocking:** spans queue in a bounded buffer and export on a background thread. A full queue drops spans; a slow or down collector never blocks or fails Trellis operations.
- **Shutdown cap:** on process exit, Trellis flushes for at most **2 seconds** (`SHUTDOWN_BOUND`) before continuing.
- **No redirects:** the HTTP client disables redirects (`Policy::none()`) so spans and authorization headers are sent only to the configured collector. Redirects fail and are logged.
- **Logging:** export errors log to stderr (`opentelemetry=warn` by default; stderr is discarded for client-auto-started daemons).
