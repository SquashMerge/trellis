//! CLI commands as daemon calls: request payloads and the reporting of results.
//! `dispatch_cli` stays in `main.rs`.
#[cfg(feature = "test-support")]
use crate::TestSettledArgs;
use crate::{
    Command, IndexArgs, MetricsArgs, ProducerAction, ProducerCommand, ProducerPickupArgs,
    ProducerPlanArgs, ProducerRunArgs, QueryArgs, RulesArgs, RulesCommand, SemanticAction,
    SemanticCommand, SemanticImportArgs, SymbolsArgs, WorkspaceArgs, print_json,
    validate_cli_metrics_options,
};
use anyhow::{Context, Result, ensure};
use trellis::model::ViewQuery;

/// The `producer_plan` and `producer_run` payload for `args`, with the caller's declared
/// environment.
fn producer_plan_payload(args: &ProducerPlanArgs) -> Result<serde_json::Value> {
    producer_plan_payload_on(args, trellis::process_info::machine_memory_mib())
}

/// [`producer_plan_payload`] on a machine with `machine_mib` of memory, which sets the memory
/// bound the caller did not name (#1840).
fn producer_plan_payload_on(
    args: &ProducerPlanArgs,
    machine_mib: Option<u64>,
) -> Result<serde_json::Value> {
    let memory_mib = args.memory_mib.unwrap_or_else(|| {
        trellis::producer::plan::default_memory_mib(&args.producer, machine_mib)
    });
    ensure!(
        trellis::producer::plan::TIMEOUT_SECS.contains(&args.timeout_secs)
            && trellis::producer::plan::MEMORY_MIB.contains(&memory_mib),
        "invalid_request: producer limits"
    );
    let executable = args
        .executable
        .as_ref()
        .map(|path| absolute_utf8(path, "invalid_request: non-UTF8 executable path"))
        .transpose()?;
    let mut settings = serde_json::Map::new();
    if let Some(features) = &args.cargo_features {
        let features: Vec<&str> = features
            .split(',')
            .map(str::trim)
            .filter(|feature| !feature.is_empty())
            .collect();
        settings.insert("cargoFeatures".into(), serde_json::json!(features));
    }
    if let Some(project) = &args.ts_project {
        settings.insert("typescriptProject".into(), serde_json::json!(project));
    }
    if let Some(name) = &args.python_project_name {
        settings.insert("pythonProjectName".into(), serde_json::json!(name));
    }
    if let Some(version) = &args.python_project_version {
        settings.insert("pythonProjectVersion".into(), serde_json::json!(version));
    }
    if let Some(tool) = &args.java_build_tool {
        settings.insert("javaBuildTool".into(), serde_json::json!(tool));
    }
    Ok(serde_json::json!({
        "version": 1,
        "producer": args.producer,
        "trustProfile": args.trust,
        "limits": {"timeoutSecs": args.timeout_secs, "memoryMiB": memory_mib},
        "executable": executable,
        "environment": trellis::producer::detect::Environment::from_process()?,
        "settings": settings,
    }))
}

/// One daemon call built from a CLI subcommand.
pub(crate) struct CliCall<'a> {
    pub(crate) operation: &'static str,
    pub(crate) workspace: &'a WorkspaceArgs,
    /// The request's `args`.
    pub(crate) payload: serde_json::Value,
    pub(crate) read_only: bool,
}
impl<'a> CliCall<'a> {
    fn new(
        operation: &'static str,
        workspace: &'a WorkspaceArgs,
        payload: serde_json::Value,
        read_only: bool,
    ) -> Self {
        Self {
            operation,
            workspace,
            payload,
            read_only,
        }
    }
}

/// Validates `command`'s arguments and builds its daemon call.
pub(crate) fn cli_call(command: &Command) -> Result<CliCall<'_>> {
    let call = CliCall::new;
    Ok(match command {
        Command::Status(args) => {
            let mut payload = serde_json::json!({});
            if args.coverage_documents {
                payload["coverageDocuments"] = serde_json::json!(true);
            }
            if let Some(language) = &args.language {
                payload["language"] = serde_json::json!(language);
            }
            call("status", &args.workspace, payload, true)
        }
        #[cfg(feature = "test-support")]
        Command::TestSettled(args) => call(
            "settled_for_tests",
            &args.workspace,
            test_settled_cli_payload(args)?,
            true,
        ),
        Command::Rules(RulesArgs {
            command: RulesCommand::Check(args),
        }) => call(
            "rules_check",
            &args.workspace,
            architecture_cli_arguments(args.pin.as_deref(), &args.paths, None)?,
            true,
        ),
        Command::Rules(RulesArgs {
            command: RulesCommand::Diff(args),
        }) => call(
            "rules_diff",
            &args.workspace,
            {
                let mut arguments =
                    architecture_cli_arguments(args.pin.as_deref(), &args.paths, None)?;
                match (&args.base, &args.base_workspace, &args.patch) {
                    (Some(base), _, _) => arguments["base"] = cli_pin(base)?,
                    (None, Some(path), _) => {
                        arguments["baseWorkspace"] = serde_json::json!(base_workspace_path(path)?)
                    }
                    // Base64, so JSON escaping cannot carry a patch within the bound past the
                    // daemon's 1 MiB frame (#1376).
                    (None, None, Some(source)) => {
                        use base64::Engine;
                        arguments["patchBase64"] = serde_json::json!(
                            base64::engine::general_purpose::STANDARD.encode(read_patch(source)?)
                        )
                    }
                    (None, None, None) => {
                        anyhow::bail!("invalid_argument: --base, --base-workspace or --patch")
                    }
                }
                arguments
            },
            true,
        ),
        Command::Rules(RulesArgs {
            command: RulesCommand::For(args),
        }) => call(
            "rules_for",
            &args.workspace,
            serde_json::json!({"paths":args.paths}),
            true,
        ),
        Command::References(args) => call(
            "references",
            &args.workspace,
            architecture_cli_arguments(args.pin.as_deref(), &args.paths, Some(args.limit))?,
            true,
        ),
        Command::Symbols(args) => {
            call("symbols", &args.workspace, symbols_cli_payload(args)?, true)
        }
        Command::Query(args) => call("query", &args.workspace, query_cli_payload(args)?, true),
        Command::Metrics(args) => {
            call("metrics", &args.workspace, metrics_cli_payload(args)?, true)
        }
        Command::Index(args) => call("index", &args.workspace, index_cli_payload(args), false),
        Command::Gc(args) => call("gc_run", &args.workspace, serde_json::json!({}), false),
        Command::Producer(ProducerCommand { action }) => match action {
            ProducerAction::Plan(args) => call(
                "producer_plan",
                &args.workspace,
                producer_plan_payload(args)?,
                true,
            ),
            ProducerAction::Run(args) => call(
                "producer_run",
                &args.plan.workspace,
                producer_run_cli_payload(args)?,
                false,
            ),
            ProducerAction::Cancel(args) => call(
                "producer_cancel",
                &args.workspace,
                serde_json::json!({"version": 1, "runId": args.run}),
                false,
            ),
            ProducerAction::Status(args) => call(
                "producer_status",
                &args.workspace,
                serde_json::json!({
                    "version": 1,
                    "runId": args.run,
                    "environment": trellis::producer::detect::Environment::from_process()?,
                }),
                true,
            ),
            ProducerAction::Pickup(args) => call(
                "producer_pickup",
                &args.workspace,
                producer_pickup_cli_payload(args)?,
                false,
            ),
            _ => unreachable!(),
        },
        Command::Semantic(SemanticCommand {
            action: SemanticAction::Import(args),
        }) => call(
            "semantic_import",
            &args.workspace,
            semantic_import_cli_payload(args)?,
            false,
        ),
        _ => unreachable!(),
    })
}

#[cfg(feature = "test-support")]
fn test_settled_cli_payload(args: &TestSettledArgs) -> Result<serde_json::Value> {
    let at = args
        .at
        .as_deref()
        .map(serde_json::from_str::<serde_json::Value>)
        .transpose()
        .context("invalid_argument: --at is not a revision")?;
    Ok(serde_json::json!({ "at": at }))
}

fn symbols_cli_payload(args: &SymbolsArgs) -> Result<serde_json::Value> {
    ensure!((1..=150).contains(&args.limit), "limit must be 1..150");
    Ok(serde_json::json!({"search": args.search, "limit": args.limit}))
}

fn query_cli_payload(args: &QueryArgs) -> Result<serde_json::Value> {
    ViewQuery {
        seed: args.seed.clone(),
        depth: args.depth,
        max_nodes: args.max_nodes,
        max_calls: args.max_calls,
        include_callbacks: args.include_callbacks,
        exclude_paths: args.exclude_path.clone(),
        semantic_producer_id: args.semantic_producer_id.clone(),
    }
    .validate()?;
    Ok(serde_json::json!({
        "seed": args.seed, "depth": args.depth, "maxNodes": args.max_nodes,
        "maxCalls": args.max_calls, "includeCallbacks": args.include_callbacks,
        "excludePaths": args.exclude_path,
        "semanticProducerId": args.semantic_producer_id
    }))
}

fn metrics_cli_payload(args: &MetricsArgs) -> Result<serde_json::Value> {
    if let Some(metric) = &args.rank_by {
        ensure!(
            args.aggregate.is_none()
                && args.metrics.is_none()
                && args.language.is_none()
                && args.sid.is_none(),
            "invalid_argument: ranked metrics conflicts with aggregate, metrics, language or sid"
        );
        let mut payload = serde_json::json!({
            "rankBy": metric, "scope": args.scope, "role": args.role
        });
        for (key, value) in [
            ("app", &args.app),
            ("sourceSetId", &args.source_set_id),
            ("path", &args.path),
        ] {
            if let Some(value) = value {
                payload[key] = serde_json::json!(value);
            }
        }
        for (key, value) in [
            ("min", &args.min),
            ("limit", &args.limit),
            ("offset", &args.offset),
        ] {
            if let Some(value) = value {
                let number: serde_json::Value = serde_json::from_str(value)
                    .map_err(|_| anyhow::anyhow!("invalid_argument: {key}"))?;
                ensure!(
                    trellis::mcp::uint(&number).is_some(),
                    "invalid_argument: {key}"
                );
                payload[key] = number;
            }
        }
        if let Some(pin) = &args.pin {
            let (generation, revision) = pin
                .rsplit_once(':')
                .context("invalid_argument: pin requires generation:revision")?;
            ensure!(
                !revision.is_empty() && revision.bytes().all(|b| b.is_ascii_digit()),
                "invalid_argument: invalid revision"
            );
            let revision = revision
                .parse::<u64>()
                .map_err(|_| anyhow::anyhow!("invalid_argument: invalid revision"))?;
            payload["pin"] =
                serde_json::json!({"indexGeneration": generation, "indexRevision": revision});
        }
        crate::daemon_main::metrics_request::metrics_request_from_args(&payload)?;
        return Ok(payload);
    }
    ensure!(
        args.min.is_none() && args.limit.is_none() && args.offset.is_none() && args.app.is_none(),
        "invalid_argument: min, limit, offset and app require rank-by"
    );
    let mut options = trellis::metrics_read::MetricsOptions {
        scope: args.scope.clone(),
        source_set_id: args.source_set_id.clone(),
        language: args.language.clone(),
        path: args.path.clone(),
        sid: args.sid.clone(),
        aggregate: args.aggregate.clone().unwrap_or_else(|| "sum".into()),
        role: args.role.clone(),
        ..Default::default()
    };
    if let Some(names) = &args.metrics {
        ensure!(
            !names.is_empty(),
            "invalid_argument: empty metrics selection"
        );
        options.metrics = names.split(',').map(str::to_owned).collect();
    }
    if let Some(pin) = &args.pin {
        let (generation, revision) = pin
            .rsplit_once(':')
            .context("invalid_argument: pin requires generation:revision")?;
        ensure!(
            !revision.is_empty() && revision.bytes().all(|byte| byte.is_ascii_digit()),
            "invalid_argument: invalid revision"
        );
        let revision = revision
            .parse::<u64>()
            .map_err(|_| anyhow::anyhow!("invalid_argument: invalid revision"))?;
        options.pin = Some(
            serde_json::from_value(serde_json::json!({
                "indexGeneration": generation, "indexRevision": revision
            }))
            .map_err(|error| anyhow::anyhow!("invalid_argument: invalid pin: {error}"))?,
        );
    }
    validate_cli_metrics_options(&options)?;
    let mut payload = serde_json::json!({
        "scope": options.scope, "sourceSetId": options.source_set_id,
        "language": options.language, "path": options.path,
        "sid": options.sid, "aggregate": options.aggregate, "role": options.role,
        "pin": options.pin
    });
    // No `--metrics` means every metric: the request leaves the option out.
    if args.metrics.is_some() {
        payload["metrics"] = serde_json::json!(options.metrics);
    }
    Ok(payload)
}

/// Its range is checked in `dispatch_cli`, after the workspace resolves.
fn index_cli_payload(args: &IndexArgs) -> serde_json::Value {
    match args.max_file_bytes {
        Some(bytes) => serde_json::json!({ "maxFileBytes": bytes }),
        None => serde_json::json!({}),
    }
}

fn producer_run_cli_payload(args: &ProducerRunArgs) -> Result<serde_json::Value> {
    ensure!(
        is_lower_hex64(&args.plan_sha256),
        "invalid_request: plan digest"
    );
    let mut payload = producer_plan_payload(&args.plan)?;
    payload["planSha256"] = serde_json::json!(args.plan_sha256);
    Ok(payload)
}

fn producer_pickup_cli_payload(args: &ProducerPickupArgs) -> Result<serde_json::Value> {
    let artifact = args
        .artifact
        .as_ref()
        .map(|path| absolute_utf8(path, "invalid_request: non-UTF8 artifact path"))
        .transpose()?;
    Ok(serde_json::json!({
        "version": 1,
        "producer": args.producer,
        "artifact": artifact,
        "clear": args.clear,
    }))
}

fn semantic_import_cli_payload(args: &SemanticImportArgs) -> Result<serde_json::Value> {
    ensure!(
        is_lower_hex64(&args.batch_sha256),
        "invalid_request: batch digest"
    );
    Ok(serde_json::json!({
        "version": 2,
        "descriptor": absolute_utf8(&args.batch, "invalid_request: non-UTF8 input path")?,
        "descriptorSha256": args.batch_sha256
    }))
}

fn is_lower_hex64(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// `path` made absolute against the current directory, as UTF-8; `non_utf8`
/// is the error when it is not.
fn absolute_utf8(path: &std::path::Path, non_utf8: &'static str) -> Result<String> {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()?.join(path)
    };
    Ok(absolute.to_str().context(non_utf8)?.to_owned())
}

/// #1459: the `--base-workspace` path as the daemon receives it: absolute, with `.`, `..` and
/// trailing separators resolved through its existing directories. A final symlink, however it
/// is spelled (`alias`, `alias/`, `alias/.`), is not followed: it is sent as that symlink for
/// the daemon to refuse. A path that does not resolve is sent as given.
fn base_workspace_path(path: &std::path::Path) -> Result<String> {
    // `components` drops `.` and trailing separators, so the symlink check sees the final name.
    let absolute: std::path::PathBuf = std::path::PathBuf::from(absolute_utf8(
        path,
        "invalid_argument: non-UTF8 base workspace path",
    )?)
    .components()
    .collect();
    let final_symlink = std::fs::symlink_metadata(&absolute)
        .is_ok_and(|metadata| metadata.file_type().is_symlink());
    let resolved = if final_symlink {
        let name = absolute.file_name();
        absolute
            .parent()
            .and_then(|parent| std::fs::canonicalize(parent).ok())
            .zip(name)
            .map(|(dir, name)| dir.join(name))
    } else {
        std::fs::canonicalize(&absolute).ok()
    };
    let resolved = resolved.unwrap_or(absolute);
    Ok(resolved
        .to_str()
        .context("invalid_argument: non-UTF8 base workspace path")?
        .to_owned())
}

/// The `--patch` of `rules diff` (#1376): the file's bytes, or stdin's for `-`, as UTF-8 text
/// of at most [`trellis::rules::CLI_PATCH_BYTES`]. A longer one is refused unread past the bound.
fn read_patch(source: &str) -> Result<String> {
    use std::io::Read;
    let limit = trellis::rules::CLI_PATCH_BYTES;
    let mut bytes = Vec::new();
    let reader: Box<dyn Read> = if source == "-" {
        Box::new(std::io::stdin())
    } else {
        Box::new(
            std::fs::File::open(source)
                .with_context(|| format!("invalid_argument: --patch {source}"))?,
        )
    };
    reader
        .take(limit as u64 + 1)
        .read_to_end(&mut bytes)
        .context("invalid_argument: --patch could not be read")?;
    ensure!(
        bytes.len() <= limit,
        "invalid_argument: --patch is larger than {limit} bytes"
    );
    String::from_utf8(bytes).map_err(|_| anyhow::anyhow!("invalid_argument: --patch is not UTF-8"))
}

/// Prints the daemon's reply for `command` and turns a reported failure into
/// the command's error.
pub(crate) fn report_cli_result(command: &Command, value: &serde_json::Value) -> Result<()> {
    let projected = rules_cli_output(command, value);
    let value = projected.as_ref();
    match command {
        Command::Metrics(args) if !args.json => print_metrics_text(value),
        _ => print_json(value)?,
    }
    match command {
        Command::Producer(ProducerCommand {
            action: ProducerAction::Pickup(args),
        }) => report_producer_pickup(args, value),
        Command::Producer(ProducerCommand {
            action: ProducerAction::Run(_),
        }) => report_producer_run(value),
        Command::Rules(RulesArgs {
            command: RulesCommand::Diff(_),
        }) => {
            report_architecture_error(value)?;
            ensure!(
                value["payload"]["counts"]["new"].as_u64().unwrap_or(0) == 0,
                "architecture deviations introduced"
            );
            Ok(())
        }
        Command::Rules(RulesArgs {
            command: RulesCommand::For(_),
        }) => report_architecture_error(value),
        Command::Rules(_) => {
            report_architecture_error(value)?;
            ensure!(
                value["payload"]["counts"]["deviates"].as_u64().unwrap_or(0) == 0,
                "architecture deviations"
            );
            Ok(())
        }
        Command::References(_) => report_architecture_error(value),
        _ => Ok(()),
    }
}

fn rules_cli_output<'a>(
    command: &Command,
    value: &'a serde_json::Value,
) -> std::borrow::Cow<'a, serde_json::Value> {
    let compact = matches!(command, Command::Rules(RulesArgs { command: RulesCommand::Check(args) }) if args.format == "compact");
    if compact {
        std::borrow::Cow::Owned(compact_rules_result(value))
    } else {
        std::borrow::Cow::Borrowed(value)
    }
}

fn compact_rules_result(value: &serde_json::Value) -> serde_json::Value {
    let mut value = value.clone();
    if let Some(payload) = value.get_mut("payload") {
        trellis::rules::output::compact_evidence(payload);
    }
    value
}

fn print_metrics_text(value: &serde_json::Value) {
    let payload = &value["payload"];
    if payload.get("metric").is_some() {
        println!(
            "metrics {}:{} metric={} scope={} app={} sourceSetId={} path={} role={} min={} catchingUp={}",
            payload["indexGeneration"].as_str().unwrap_or("?"),
            payload["indexRevision"],
            payload["metric"],
            payload["scope"],
            payload["app"],
            payload["sourceSetId"],
            payload["path"],
            payload["role"],
            payload["min"],
            value["catchingUp"]
        );
        println!(
            "eligibleCount={} crossingCount={}",
            payload["eligibleCount"], payload["crossingCount"]
        );
        if let Some(rows) = payload["declarations"].as_array() {
            for row in rows {
                println!(
                    "{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}",
                    row["value"],
                    row["sourceSetId"],
                    row["language"],
                    row["path"],
                    row["range"],
                    row["kind"],
                    row["name"],
                    row["sid"],
                    row["role"]
                );
            }
            println!(
                "page offset={} returned={} next={} total={}",
                payload["page"]["offset"],
                rows.len(),
                payload["page"]["nextOffset"],
                payload["page"]["total"]
            );
        }
        println!("partialFiles={}", payload["partialFiles"]);
        return;
    }
    println!(
        "metrics {}:{} ({}, {}, role={}, catchingUp={})",
        payload["indexGeneration"].as_str().unwrap_or("?"),
        payload["indexRevision"],
        payload["scope"].as_str().unwrap_or("?"),
        payload["aggregate"].as_str().unwrap_or("?"),
        payload["role"].as_str().unwrap_or("?"),
        value["catchingUp"]
    );
    for kind in ["declarations", "files", "directories"] {
        if let Some(rows) = payload[kind].as_array() {
            for row in rows {
                println!(
                    "{} {} {} {} {}",
                    kind,
                    row["sourceSetId"].as_str().unwrap_or("?"),
                    row["path"].as_str().unwrap_or("?"),
                    row["sid"].as_str().unwrap_or(""),
                    row["metrics"]
                );
            }
        }
    }
}

fn report_producer_pickup(args: &ProducerPickupArgs, value: &serde_json::Value) -> Result<()> {
    if args.artifact.is_some() && value["state"] != "done" {
        anyhow::bail!(
            "{}: producer pickup {}",
            value["errorCode"].as_str().unwrap_or("index_failed"),
            value["state"].as_str().unwrap_or("failed")
        );
    }
    Ok(())
}

fn report_producer_run(value: &serde_json::Value) -> Result<()> {
    if value["state"] == "done" {
        return Ok(());
    }
    // One line saying why (#967); the reply on stdout has the stderr lines.
    use std::io::Write;
    let mut note = String::new();
    if let Ok(Some(failure)) = serde_json::from_value::<Option<trellis::producer::failure::Failure>>(
        value["failure"].clone(),
    ) {
        let code = value["errorCode"]
            .as_str()
            .or(value["outcome"].as_str())
            .unwrap_or("producer_failed");
        let _ = writeln!(
            std::io::stderr(),
            "{}",
            trellis::producer::failure::cli_line(code, &failure)
        );
        let producer = value["producer"].as_str().unwrap_or("The producer");
        if let Some(text) = trellis::producer::failure::import_limit_note(producer, code, &failure)
        {
            note = format!(". {text}");
        }
    }
    anyhow::bail!(
        "{}: producer run {}{note}",
        value["errorCode"].as_str().unwrap_or("producer_failed"),
        value["state"].as_str().unwrap_or("failed")
    );
}

fn report_architecture_error(value: &serde_json::Value) -> Result<()> {
    ensure!(
        value.get("error").is_none(),
        "architecture evaluation failed"
    );
    Ok(())
}

fn architecture_cli_arguments(
    pin: Option<&str>,
    paths: &[String],
    limit: Option<usize>,
) -> Result<serde_json::Value> {
    let mut arguments = serde_json::json!({"paths":paths});
    if let Some(limit) = limit {
        ensure!(
            (1..=50).contains(&limit),
            "invalid_argument: limit must be 1..50"
        );
        arguments["limit"] = serde_json::json!(limit);
    }
    if let Some(pin) = pin {
        arguments["expectedBasis"] = cli_pin(pin)?;
    }
    Ok(arguments)
}

/// A `generation:revision` pin argument as its wire object.
fn cli_pin(pin: &str) -> Result<serde_json::Value> {
    let (generation, revision) = pin
        .rsplit_once(':')
        .context("invalid_argument: pin requires generation:revision")?;
    ensure!(
        !revision.is_empty() && revision.bytes().all(|b| b.is_ascii_digit()),
        "invalid_argument: revision"
    );
    let pin: trellis::model::IndexPin = serde_json::from_value(serde_json::json!({
        "indexGeneration":generation,
        "indexRevision":revision.parse::<u64>().context("invalid_argument: revision")?,
    }))
    .context("invalid_argument: pin")?;
    Ok(serde_json::to_value(pin)?)
}

#[cfg(test)]
mod producer_memory_tests {
    use super::*;
    use clap::Parser;

    fn memory(extra: &[&str], machine_mib: Option<u64>) -> serde_json::Value {
        let argv = ["trellis", "producer", "plan", "--producer"];
        let cli = crate::Cli::try_parse_from(argv.iter().chain(extra)).unwrap();
        let Command::Producer(ProducerCommand {
            action: ProducerAction::Plan(args),
        }) = &cli.command
        else {
            panic!("a producer plan");
        };
        let payload = producer_plan_payload_on(args, machine_mib).unwrap();
        payload["limits"]["memoryMiB"].clone()
    }

    /// #1840: the machine sets rust-analyzer's default only, and an explicit bound always wins,
    /// the old default included.
    #[test]
    fn the_memory_bound_defaults_by_producer_and_machine() {
        const GIB: u64 = 1024;
        assert_eq!(memory(&["rust-analyzer"], Some(64 * GIB)), 16384);
        assert_eq!(memory(&["rust-analyzer"], Some(24 * GIB)), 12288);
        assert_eq!(memory(&["rust-analyzer"], Some(8 * GIB)), 8192);
        assert_eq!(memory(&["rust-analyzer"], None), 8192);
        assert_eq!(memory(&["scip-typescript"], Some(64 * GIB)), 8192);
        for explicit in ["8192", "640", "32768"] {
            let args = ["rust-analyzer", "--memory-mib", explicit];
            let bound = explicit.parse::<u64>().unwrap();
            assert_eq!(memory(&args, Some(64 * GIB)), bound);
        }
    }
}

#[cfg(test)]
mod compact_rules_tests {
    use super::*;
    use clap::Parser;
    use serde_json::json;

    #[test]
    fn compact_rules_cli_formats() {
        for operation in ["check"] {
            for format in [None, Some("json"), Some("compact")] {
                let mut argv = vec!["trellis", "rules", operation];
                if let Some(format) = format {
                    argv.extend(["--format", format]);
                }
                let cli = crate::Cli::try_parse_from(argv).unwrap();
                let call = cli_call(&cli.command).unwrap();
                assert_eq!(call.operation, format!("rules_{operation}"));
                let full = json!({"payload":{"instances":[{"evidence":[
                    {"kind":"call","spelling":"f()","revisionId":"r"}]}]}});
                let projected = rules_cli_output(&cli.command, &full);
                let expected = if format == Some("compact") {
                    json!({"payload":{"instances":[{"evidence":[{"kind":"call","spelling":"f()"}]}]}})
                } else {
                    full.clone()
                };
                assert_eq!(projected.as_ref(), &expected);
                assert!(
                    call.payload.get("compact").is_none(),
                    "presentation stays local"
                );
            }
        }
        let value = json!({"payload":{"counts":{"deviates":1},"instances":[
            {"evidence":[{"kind":"call","spelling":"f()","revisionId":"r","provenanceId":"p"},
                {"kind":"declaration","range":{"start":1,"end":2},"revisionId":"r"}],
             "constraints":[{"evidence":[{"kind":"call","provenanceId":"p"}]}]}]}});
        let compact = compact_rules_result(&value);
        let mut expected = value.clone();
        trellis::rules::output::compact_evidence(&mut expected["payload"]);
        assert_eq!(compact, expected);
        assert!(
            value["payload"]["instances"][0]["evidence"][0]
                .get("revisionId")
                .is_some()
        );
        assert!(
            compact["payload"]["instances"][0]["evidence"][0]
                .get("revisionId")
                .is_none()
        );
    }
}
