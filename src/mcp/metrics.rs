//! Ranked callable arguments and complete-frame prefix fitting.
use super::{architecture, tools, wire};
use crate::metrics_ranked::{RankedMetric, RankedMetricsOptions};
use serde_json::{Value, json};

pub const NAME: &str = "trellis_metrics";

pub fn entry() -> Value {
    serde_json::from_str(include_str!("metrics_entry.json")).expect("static ranked metrics catalog")
}

pub(super) fn options(
    args: &serde_json::Map<String, Value>,
) -> anyhow::Result<RankedMetricsOptions> {
    let mut options = RankedMetricsOptions::new(
        args.get("metric")
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow::anyhow!("invalid metric"))?
            .parse::<RankedMetric>()?,
    );
    for (field, target) in [("scope", &mut options.scope), ("role", &mut options.role)] {
        if let Some(value) = args.get(field) {
            *target = value
                .as_str()
                .ok_or_else(|| anyhow::anyhow!("invalid {field}"))?
                .to_owned();
        }
    }
    for (field, target) in [
        ("app", &mut options.app),
        ("sourceSetId", &mut options.source_set_id),
        ("path", &mut options.path),
    ] {
        if let Some(value) = args.get(field) {
            *target = Some(
                value
                    .as_str()
                    .ok_or_else(|| anyhow::anyhow!("invalid {field}"))?
                    .to_owned(),
            );
        }
    }
    for (field, target) in [
        ("limit", &mut options.limit),
        ("offset", &mut options.offset),
    ] {
        if let Some(value) = args.get(field) {
            *target = wire::uint(value).ok_or_else(|| anyhow::anyhow!("invalid {field}"))?;
        }
    }
    options.min = args
        .get("min")
        .map(|value| wire::uint(value).ok_or_else(|| anyhow::anyhow!("invalid min")))
        .transpose()?;
    options.pin = super::validated_expected_basis(args);
    options.validate()?;
    Ok(options)
}

pub(super) fn failure(id: &Value, error: &anyhow::Error) -> Value {
    let mut envelope = if error.to_string().starts_with("invalid_rules") {
        tools::failure(id, "invalid_rules")
    } else if error.to_string().starts_with("range_too_large") {
        tools::failure(id, "range_too_large")
    } else {
        architecture::failure(id, error)
    };
    if let Some(error) = envelope["error"].as_object_mut() {
        error.remove("diagnostic");
    }
    envelope
}

pub(super) fn capped(id: &Value, envelope: Value, modern: bool) -> Value {
    fit(id, envelope, modern, wire::RESPONSE_BYTES)
}

fn fit(id: &Value, mut envelope: Value, modern: bool, cap: usize) -> Value {
    if envelope.get("data").is_none() {
        return tools::result(NAME, envelope, modern);
    }
    let rows = std::mem::take(
        envelope["data"]["declarations"]
            .as_array_mut()
            .expect("ranked declarations"),
    );
    let offset = wire::uint(&envelope["data"]["page"]["offset"]).expect("ranked offset");
    let total = wire::uint(&envelope["data"]["page"]["total"]).expect("ranked total");
    let frame_bytes = |envelope: &Value| {
        serde_json::to_vec(&architecture::response(
            id,
            tools::result(NAME, envelope.clone(), modern),
        ))
        .map_or(usize::MAX, |bytes| bytes.len())
    };
    let failed =
        |envelope: &Value| tools::result(NAME, tools::response_too_large(id, envelope), modern);
    envelope["data"]["page"]["nextOffset"] = Value::Null;
    // Counts and whole-scope partialFiles are fixed metadata, including on empty pages.
    if frame_bytes(&envelope) >= cap {
        return failed(&envelope);
    }
    let budget = 24_576usize
        .saturating_sub(frame_bytes(&envelope))
        .saturating_sub(64);
    let mut used = 0usize;
    let mut emitted = 0u64;
    for row in rows {
        let size = serde_json::to_vec(&row).map_or(usize::MAX, |bytes| bytes.len() + 1);
        if emitted > 0 && used.saturating_add(size) > budget {
            break;
        }
        envelope["data"]["declarations"]
            .as_array_mut()
            .expect("ranked declarations")
            .push(row);
        emitted += 1;
        envelope["data"]["page"]["nextOffset"] =
            json!((offset + emitted < total).then_some(offset + emitted));
        if frame_bytes(&envelope) >= cap {
            return failed(&envelope);
        }
        used = used.saturating_add(size);
        if used > budget {
            break;
        }
    }
    envelope["data"]["page"]["nextOffset"] =
        json!((offset + emitted < total).then_some(offset + emitted));
    if frame_bytes(&envelope) >= cap {
        return failed(&envelope);
    }
    tools::result(NAME, envelope, modern)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn envelope(rows: Vec<Value>, offset: u64, total: u64) -> Value {
        let mut envelope = architecture::envelope(
            &json!(1),
            json!({
                "indexGeneration":"123e4567-e89b-42d3-a456-426614174000",
                "indexRevision":1, "declarations":rows,
                "eligibleCount":total + 1, "crossingCount":total,
                "page":{"offset":offset,"nextOffset":null,"total":total},
                "partialFiles":[{"path":"a.rs","reason":"syntax_error"}]
            }),
        );
        envelope["workspace"] = json!("/w");
        envelope["catchingUp"] = json!(false);
        envelope
    }

    #[test]
    fn metrics_ranked_frame_fit_preserves_fixed_metadata() {
        let original = envelope(vec![json!({"name":"x".repeat(30_000)})], 2, 4);
        let result = capped(&json!(1), original.clone(), false);
        let fitted = &result["structuredContent"];
        assert_eq!(fitted["data"]["declarations"].as_array().unwrap().len(), 1);
        assert_eq!(fitted["data"]["page"]["nextOffset"], 3);
        for field in ["partialFiles", "eligibleCount", "crossingCount"] {
            assert_eq!(fitted["data"][field], original["data"][field], "{field}");
        }
    }

    #[test]
    fn metrics_ranked_frame_fit() {
        let id = json!(format!("{}aa", "\0".repeat(42)));
        for modern in [false, true] {
            let mut original = envelope(
                (0..4)
                    .map(|i| json!({"name":format!("{i}{}", "\\\n".repeat(4_000))}))
                    .collect(),
                5,
                12,
            );
            original["requestId"] = id.clone();
            let result = capped(&id, original.clone(), modern);
            let fitted = &result["structuredContent"];
            assert_eq!(fitted["requestId"], id);
            let count = fitted["data"]["declarations"].as_array().unwrap().len();
            assert!((1..4).contains(&count));
            assert_eq!(
                fitted["data"]["declarations"],
                json!(&original["data"]["declarations"].as_array().unwrap()[..count])
            );
            assert_eq!(fitted["data"]["page"]["nextOffset"], 5 + count);
            assert_eq!(
                fitted["data"]["partialFiles"],
                original["data"]["partialFiles"]
            );
            let frame = serde_json::to_vec(&architecture::response(&id, result)).unwrap();
            assert!(frame.len() < wire::RESPONSE_BYTES);

            for (offset, total) in [(0, 0), (4, 4)] {
                let mut fixed = envelope(vec![], offset, total);
                fixed["data"]["partialFiles"] = json!(["x".repeat(27_000)]);
                let terminal = capped(&id, fixed.clone(), modern);
                assert_eq!(terminal["isError"], false);
                assert_eq!(terminal["structuredContent"], fixed);
                fixed["data"]["partialFiles"] = json!(["x".repeat(66_000)]);
                let failed = capped(&id, fixed, modern);
                assert_eq!(
                    failed["structuredContent"]["error"]["code"],
                    "response_too_large"
                );
                assert!(failed["structuredContent"].get("data").is_none());
            }
            let mut fixed = envelope(vec![json!({"name":"x"})], 0, 2);
            fixed["data"]["partialFiles"] = json!(["x".repeat(27_000)]);
            let fitted = capped(&id, fixed, modern);
            assert_eq!(fitted["isError"], false);
            assert_eq!(fitted["structuredContent"]["data"]["page"]["nextOffset"], 1);

            let oversized = envelope(vec![json!({"name":"x".repeat(66_000)})], 0, 1);
            let failed = capped(&id, oversized, modern);
            assert_eq!(
                failed["structuredContent"]["error"]["code"],
                "response_too_large"
            );
            assert!(failed["structuredContent"].get("data").is_none());
            let reduced = fit(
                &id,
                envelope(vec![json!({"name":"x".repeat(900)})], 0, 1),
                modern,
                1_000,
            );
            assert_eq!(
                reduced["structuredContent"]["error"]["code"],
                "response_too_large"
            );
        }
    }
}
