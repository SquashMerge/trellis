//! Metrics options decoded from a daemon request, and the test-support metrics hooks.
use crate::validate_cli_metrics_options;
use anyhow::{Context, Result, ensure};
#[cfg(feature = "test-support")]
use std::time::Duration;

#[cfg(feature = "test-support")]
pub(super) fn metrics_test_duration_file(name: &str) -> Option<Duration> {
    std::env::var(name)
        .ok()
        .and_then(|path| std::fs::read_to_string(path).ok())
        .and_then(|value| value.trim().parse::<u64>().ok())
        .map(Duration::from_millis)
}

#[cfg(feature = "test-support")]
pub(super) fn metrics_test_phase(mark: &[u8]) {
    use std::io::Write;
    if let Ok(path) = std::env::var("TRELLIS_TEST_METRICS_PHASE_ORDER_FILE")
        && let Ok(mut file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
    {
        let _ = file.write_all(mark);
    }
}

#[derive(Debug)]
pub(crate) enum MetricsRequest {
    Ordinary(trellis::metrics_read::MetricsOptions),
    Ranked(trellis::metrics_ranked::RankedMetricsOptions),
}

pub(crate) fn metrics_request_from_args(args: &serde_json::Value) -> Result<MetricsRequest> {
    let fields = args
        .as_object()
        .context("invalid_argument: metrics args object")?;
    if !fields.contains_key("rankBy") {
        return metrics_options_from_request(args).map(MetricsRequest::Ordinary);
    }
    ensure!(
        fields.keys().all(|key| matches!(
            key.as_str(),
            "rankBy"
                | "scope"
                | "role"
                | "app"
                | "sourceSetId"
                | "path"
                | "pin"
                | "min"
                | "limit"
                | "offset"
        )),
        "invalid_argument: unknown ranked metrics option"
    );
    fn optional<T: serde::de::DeserializeOwned>(
        args: &serde_json::Value,
        key: &str,
    ) -> Result<Option<T>> {
        args.get(key)
            .map(|value| {
                ensure!(!value.is_null(), "invalid_argument: {key}");
                serde_json::from_value(value.clone())
                    .map_err(|_| anyhow::anyhow!("invalid_argument: {key}"))
            })
            .transpose()
    }
    fn number(args: &serde_json::Value, key: &str) -> Result<Option<u64>> {
        args.get(key)
            .map(|value| {
                trellis::mcp::uint(value).with_context(|| format!("invalid_argument: {key}"))
            })
            .transpose()
    }
    let metric = args["rankBy"]
        .as_str()
        .context("invalid_argument: rankBy")?
        .parse()
        .map_err(|_| anyhow::anyhow!("invalid_argument: rankBy"))?;
    let mut options = trellis::metrics_ranked::RankedMetricsOptions::new(metric);
    options.scope = optional(args, "scope")?.unwrap_or_else(|| "revision".into());
    options.role = optional(args, "role")?.unwrap_or_else(|| "all".into());
    options.app = optional(args, "app")?;
    options.source_set_id = optional(args, "sourceSetId")?;
    options.path = optional(args, "path")?;
    options.pin = optional(args, "pin")?;
    options.min = number(args, "min")?;
    options.limit = number(args, "limit")?.unwrap_or(20);
    options.offset = number(args, "offset")?.unwrap_or(0);
    options
        .validate()
        .map_err(|error| anyhow::anyhow!("invalid_argument: {error}"))?;
    Ok(MetricsRequest::Ranked(options))
}

fn metrics_options_from_request(
    args: &serde_json::Value,
) -> Result<trellis::metrics_read::MetricsOptions> {
    fn field<T: serde::de::DeserializeOwned>(args: &serde_json::Value, name: &str) -> Result<T> {
        serde_json::from_value(args[name].clone())
            .map_err(|error| anyhow::anyhow!("invalid_argument: {name}: {error}"))
    }
    let fields = args
        .as_object()
        .context("invalid_argument: metrics args object")?;
    ensure!(
        fields.keys().all(|key| matches!(
            key.as_str(),
            "scope"
                | "aggregate"
                | "role"
                | "sourceSetId"
                | "language"
                | "path"
                | "sid"
                | "metrics"
                | "pin"
        )),
        "invalid_argument: unknown metrics option"
    );
    ensure!(
        fields
            .get("metrics")
            .is_none_or(|value| value.as_array().is_some_and(|names| !names.is_empty())),
        "invalid_argument: empty metrics selection"
    );
    let options = trellis::metrics_read::MetricsOptions {
        workbench: false,
        scope: args["scope"]
            .as_str()
            .context("invalid_argument: scope")?
            .to_owned(),
        aggregate: args["aggregate"]
            .as_str()
            .context("invalid_argument: aggregate")?
            .to_owned(),
        role: if fields.contains_key("role") {
            field(args, "role")?
        } else {
            "all".into()
        },
        source_set_id: field(args, "sourceSetId")?,
        language: field(args, "language")?,
        path: field(args, "path")?,
        sid: field(args, "sid")?,
        metrics: if args.get("metrics").is_some() {
            field(args, "metrics")?
        } else {
            vec![]
        },
        pin: field(args, "pin")?,
        top_cognitive: None,
    };
    validate_cli_metrics_options(&options)?;
    Ok(options)
}

#[cfg(test)]
mod metrics_request_tests {
    use super::{MetricsRequest, metrics_options_from_request, metrics_request_from_args};
    use serde_json::json;

    #[test]
    fn metrics_ranked_decoder_defaults() {
        let MetricsRequest::Ranked(options) =
            metrics_request_from_args(&json!({"rankBy": "cognitive"})).unwrap()
        else {
            panic!("expected ranked request");
        };
        assert_eq!(options.limit, 20);
        assert_eq!(options.offset, 0);
        assert_eq!(options.scope, "revision");
        assert_eq!(options.role, "all");
        assert_eq!(options.min, None);
    }

    #[test]
    fn metrics_ranked_default_scope_work_budget() {
        let budget = |args| {
            crate::metrics_work_budget(&crate::protocol::Request {
                id: 1,
                operation: "metrics".into(),
                payload: json!({"args": args}),
            })
        };
        let minimal = json!({"rankBy": "cognitive"});
        let MetricsRequest::Ranked(options) = metrics_request_from_args(&minimal).unwrap() else {
            panic!("expected ranked request");
        };
        assert_eq!(options.scope, "revision");
        assert_eq!(budget(minimal), std::time::Duration::from_secs(300));
        for args in [
            json!({"rankBy": "loc", "scope": "revision"}),
            json!({"rankBy": "loc", "scope": "directory"}),
            json!({"scope": "revision", "aggregate": "sum"}),
            json!({"scope": "directory", "aggregate": "sum"}),
        ] {
            assert_eq!(budget(args), std::time::Duration::from_secs(300));
        }
        for args in [
            json!({"scope": "file", "aggregate": "sum"}),
            json!({"scope": "declaration", "aggregate": "sum"}),
            json!({"aggregate": "sum"}),
            json!({"rankBy": "loc", "scope": null}),
            json!({"rankBy": "loc", "scope": ""}),
        ] {
            assert_eq!(budget(args), std::time::Duration::from_secs(30));
        }
    }

    #[test]
    fn metrics_ranked_decoder_closed_fields_and_exact_numbers() {
        let pin = json!({
            "indexGeneration": "6f1f0a52-0d0c-4d6e-9a43-0c1a3e3a8b11",
            "indexRevision": 1
        });
        for offset in [1, 9007199254740991_u64] {
            let error = metrics_request_from_args(&json!({"rankBy": "loc", "offset": offset}))
                .unwrap_err()
                .to_string();
            assert!(error.contains("invalid_argument"), "{error}");
            assert!(error.contains("expectedBasis/--pin"), "{error}");
        }
        for key in [
            "scope",
            "role",
            "app",
            "sourceSetId",
            "path",
            "pin",
            "min",
            "limit",
            "offset",
            "rankBy",
        ] {
            let mut args = json!({"rankBy": "loc"});
            args[key] = serde_json::Value::Null;
            assert!(
                metrics_request_from_args(&args)
                    .unwrap_err()
                    .to_string()
                    .contains("invalid_argument"),
                "{key}"
            );
            args[key] = json!([]);
            assert!(metrics_request_from_args(&args).is_err(), "{key}");
            args[key] = json!(true);
            assert!(metrics_request_from_args(&args).is_err(), "{key}");
        }
        for key in ["aggregate", "metrics", "language", "sid", "extra"] {
            let mut args = json!({"rankBy": "loc"});
            args[key] = json!("anything");
            assert!(metrics_request_from_args(&args).is_err(), "{key}");
        }
        for key in ["min", "limit", "offset", "app"] {
            let mut args = json!({"scope": "revision", "aggregate": "sum"});
            args[key] = json!(1);
            assert!(metrics_request_from_args(&args).is_err(), "{key}");
        }
        for key in ["min", "limit", "offset"] {
            for spelling in [
                "null",
                "true",
                "\"1\"",
                "[]",
                "{}",
                "-1",
                "1.1",
                "9007199254740992",
                "1e100",
            ] {
                let args =
                    serde_json::from_str(&format!(r#"{{"rankBy":"loc","{key}":{spelling}}}"#))
                        .unwrap();
                assert!(
                    metrics_request_from_args(&args).is_err(),
                    "{key}={spelling}"
                );
            }
        }
        for spelling in ["1", "1.0", "1e0", "10e-1"] {
            let mut args: serde_json::Value = serde_json::from_str(&format!(
                r#"{{"rankBy":"loc","min":{spelling},"limit":{spelling},"offset":{spelling}}}"#
            ))
            .unwrap();
            args["pin"] = pin.clone();
            let MetricsRequest::Ranked(options) = metrics_request_from_args(&args).unwrap() else {
                panic!("expected ranked");
            };
            assert_eq!(
                (options.min, options.limit, options.offset),
                (Some(1), 1, 1)
            );
        }
        for args in [
            json!({"rankBy": "unknown"}),
            json!({"rankBy": true}),
            json!({"rankBy": "loc", "scope": "file"}),
            json!({"rankBy": "loc", "scope": "declaration"}),
            json!({"rankBy": "loc", "limit": 0}),
            json!({"rankBy": "loc", "limit": 51}),
            json!({"rankBy": "loc", "role": "unknown"}),
            json!({"rankBy": "loc", "app": ""}),
            json!({"rankBy": "loc", "scope": "directory", "app": "web"}),
            json!({"rankBy": "loc", "path": "src"}),
            json!({"rankBy": "loc", "sourceSetId": "bad"}),
        ] {
            assert!(metrics_request_from_args(&args).is_err(), "{args}");
        }
        let args = json!({"rankBy": "parameters", "pin": pin, "min": 9007199254740991_u64, "offset": 9007199254740991_u64});
        assert!(metrics_request_from_args(&args).is_ok());
        let directory = json!({
            "rankBy":"parameters", "scope":"directory",
            "sourceSetId": format!("source-set:v1:path-{}", "a".repeat(64)), "path":"",
            "role":"test", "min":0, "limit":50, "offset":0
        });
        let MetricsRequest::Ranked(options) = metrics_request_from_args(&directory).unwrap() else {
            panic!("expected ranked directory");
        };
        assert_eq!(options.path.as_deref(), Some(""));
        assert_eq!(options.role, "test");
        let mut conflicting = directory;
        conflicting["app"] = json!("web");
        assert!(metrics_request_from_args(&conflicting).is_err());
        assert!(matches!(
            metrics_request_from_args(&json!({"scope": "revision", "aggregate": "sum"})).unwrap(),
            MetricsRequest::Ordinary(_)
        ));
    }

    #[test]
    fn role_selection_defaults_and_strict_daemon_option_validation() {
        let args = json!({"scope": "revision", "aggregate": "sum"});
        assert_eq!(metrics_options_from_request(&args).unwrap().role, "all");
        for role in ["production", "all", "test"] {
            let mut selected = args.clone();
            selected["role"] = json!(role);
            assert_eq!(metrics_options_from_request(&selected).unwrap().role, role);
        }
        for role in [
            json!(""),
            json!("unknown"),
            json!("Production"),
            json!(null),
            json!(true),
            json!(["all"]),
        ] {
            let mut invalid = args.clone();
            invalid["role"] = role;
            let error = metrics_options_from_request(&invalid).unwrap_err();
            assert!(error.to_string().contains("invalid_argument"), "{error}");
        }
        let mut unknown = args;
        unknown["roles"] = json!("production");
        assert!(
            metrics_options_from_request(&unknown)
                .unwrap_err()
                .to_string()
                .contains("unknown metrics option")
        );
    }

    /// The shared identifier rules: both published source-set forms (#984)
    /// and the first failing rule's message.
    #[test]
    fn identifier_rules_are_shared_and_accept_both_source_set_forms() {
        let path_id = format!("source-set:v1:path-{}", "a".repeat(64));
        let uuid_id = "source-set:v1:6f1f0a52-0d0c-4d6e-9a43-0c1a3e3a8b11";
        let file = |id: &str| {
            json!({"scope": "file", "aggregate": "sum", "sourceSetId": id,
                   "path": "src/a.rs", "language": "rust"})
        };
        for id in [path_id.as_str(), uuid_id] {
            let options = metrics_options_from_request(&file(id)).unwrap();
            assert_eq!(options.source_set_id.as_deref(), Some(id));
        }
        let rejected =
            |args: serde_json::Value| metrics_options_from_request(&args).unwrap_err().to_string();
        for invalid in [
            "garbage",
            "source-set:v2:6f1f0a52-0d0c-4d6e-9a43-0c1a3e3a8b11",
            "source-set:v1:6F1F0A52-0D0C-4D6E-9A43-0C1A3E3A8B11",
            "source-set:v1:6f1f0a520d0c4d6e9a430c1a3e3a8b11",
            "source-set:v1:path-abc",
        ] {
            assert_eq!(
                rejected(file(invalid)),
                "invalid_argument: source set ID",
                "{invalid}"
            );
        }
        let mut args = file(&path_id);
        args["path"] = json!("src/a:b.rs");
        assert_eq!(rejected(args.clone()), "invalid_argument: path");
        // Source set ID is reported ahead of a bad path or language.
        args["sourceSetId"] = json!(path_id.to_uppercase());
        assert_eq!(rejected(args), "invalid_argument: source set ID");
        let mut args = file(&path_id);
        args["language"] = json!("go");
        assert_eq!(rejected(args), "invalid_argument: language");
        let mut args = file(&path_id);
        args["scope"] = json!("declaration");
        args.as_object_mut().unwrap().remove("language");
        args["sid"] = json!(format!("sid:v1:{}", "A".repeat(32)));
        assert_eq!(rejected(args), "invalid_argument: sid");
    }
}
