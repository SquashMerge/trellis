# Telemetry: exporting spans to an OTLP collector

Trellis can send OpenTelemetry trace spans for its own work to any OTLP/HTTP collector,
such as [SquashMerge Glasshouse](https://github.com/SquashMerge/glasshouse), a local
OpenTelemetry Collector or Jaeger (#1442). It's **off by default**. With no endpoint
configured, Trellis builds no exporter, opens no connection and keeps no buffers.

## Turn it on

Set the standard OpenTelemetry environment variables for the process that should export:

| Variable | Use |
|---|---|
| `OTEL_EXPORTER_OTLP_ENDPOINT` | Base URL; Trellis posts to `<base>/v1/traces`. Setting this (or the next one) is what turns export on. |
| `OTEL_EXPORTER_OTLP_TRACES_ENDPOINT` | Full traces URL, used as is. Overrides the base URL. |
| `OTEL_EXPORTER_OTLP_HEADERS` | Request headers, such as authorization: `key=value,key=value`. |
| `OTEL_RESOURCE_ATTRIBUTES` | Your own resource attributes, for example `benchmark.task=t17,benchmark.arm=trellis`. |
| `OTEL_EXPORTER_OTLP_TIMEOUT`, `OTEL_EXPORTER_OTLP_TRACES_TIMEOUT` | Export timeout in milliseconds (default 10000, at most 3600000). |
| `OTEL_EXPORTER_OTLP_COMPRESSION` | `gzip` to compress exports. |
| `OTEL_BSP_MAX_QUEUE_SIZE` | Spans held for export (default 2048, at most 65536). |
| `OTEL_BSP_MAX_EXPORT_BATCH_SIZE` | Spans per export (default 512, or the queue size if smaller; never more than the queue). |
| `OTEL_BSP_SCHEDULE_DELAY` | Milliseconds between exports (default 5000, at most 3600000). |

`OTEL_SDK_DISABLED=true` or `OTEL_TRACES_EXPORTER=none` keeps export off. Headers or
resource attributes alone don't turn it on. Every number above must be a whole number from 1
to its ceiling. An invalid one logs a warning naming the variable and leaves telemetry off;
Trellis itself keeps working.

Trellis exports OTLP over **HTTP/protobuf** only. `OTEL_EXPORTER_OTLP_PROTOCOL=http/json`
logs a warning and exports protobuf, which every OTLP/HTTP collector accepts. `grpc` logs
a warning and leaves telemetry off. There's no `[telemetry]` table in
`config.toml`: the environment is per process, so each run can carry its own resource
attributes.

### Which process exports

- **`trellis mcp`** exports one span per tool call, using the environment your agent
  gives it. Set the variables in the MCP server's `env`.
- **The daemon** exports index, import, Architecture and producer spans, using the
  environment it started with. When `trellis mcp` or a CLI command starts the daemon, it
  inherits that command's environment. A daemon that is already running keeps its own,
  so stop it first (`trellis daemon stop`) if its spans should carry a new endpoint or new
  attributes.

### Glasshouse

Glasshouse ingests traces at `/v1/traces` with the project selected by a header
(see its OTel ingest guide). For Claude Code, add `env` to the server in `.mcp.json`:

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

Any other collector works the same way: point `OTEL_EXPORTER_OTLP_ENDPOINT` at its
OTLP/HTTP port (4318 for the OpenTelemetry Collector).

## What is exported

Every span's resource has `service.name=trellis` (even if `OTEL_SERVICE_NAME` is set for
the agent), `service.version`, `trellis.process` (`mcp` or `daemon`), the SDK's
`telemetry.sdk.*`, and your `OTEL_RESOURCE_ATTRIBUTES`. Every span has `trellis.outcome`:
`ok`, or a typed failure code that is also `error.type` and the error status.

| Span | Process | Attributes |
|---|---|---|
| `tools/call <tool>` (or `prompts/get <prompt>`) | `mcp` | `mcp.method.name`, `gen_ai.tool.name` (`unknown` for a name outside the catalog), `trellis.mcp.response_bytes`, `trellis.mcp.freshness` (`catchingUp`, `stale`, `possiblyStale`, `fresh` or `none`), `trellis.mcp.partial`, `trellis.mcp.truncated`. Timed from the request's arrival to the answer the relay wrote. |
| `trellis.index` | `daemon` | `trellis.trigger`: `startup` (a checkout's activation, which builds a new checkout's first index), `rebuild`, `request` (a queued index), `watcher` or `periodic`. `trellis.index.mode`: `local`, `full` or `unchanged` for a request; `changed` or `unchanged` for the watcher. |
| `trellis.semantic_import` | `daemon` | `trellis.trigger` (`request`). |
| `trellis.architecture.build` | `daemon` | `trellis.architecture.path` (`full` or `incremental`), and for an incremental build the dirty, patched and reused document counts. |
| `trellis.producer.run` | `daemon` | `trellis.producer`, `trellis.producer.trust_profile`, `trellis.producer.origin` (`manual` or `auto`), `trellis.producer.result`. |

Spans carry fixed labels, codes, counts, sizes and timings only: never source text, symbol
names, queries, paths, tokens or error chains. A test inspects the exported spans to hold
this.

## Failure behaviour

- Spans queue in a bounded buffer and are exported from a background thread. A full
  queue drops spans; a down or slow collector never blocks or fails Trellis work.
- Export errors go to the process's stderr log (`opentelemetry=warn` by default; the
  daemon's stderr is discarded when a client starts it).
- At exit, Trellis waits at most 2 seconds for the last export.
- Exports never follow a redirect, so the spans and your headers (such as an ingest token)
  go only to the configured collector. A redirecting collector's export fails and is logged.
