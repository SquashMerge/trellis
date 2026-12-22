//! A rules check's reply with each repeated evidence value written once (#1823).
//!
//! An evidence entry repeats its proof's basis, its documents, its target and its owner, and
//! a large checkout has tens of thousands of entries. The CLI asks for the shared form with
//! [`SHARE`] and restores the reply before it prints it, so nothing of the answer changes. A
//! caller that doesn't ask, such as an older CLI, gets the plain reply.
use anyhow::{Context, Result, ensure};
use serde_json::Value;
use std::collections::HashMap;

/// The request's field that asks for the shared form.
pub const SHARE: &str = "shareEvidence";
/// The reply's table of the shared values.
const VALUES: &str = "evidenceValues";
/// The most bytes an architecture read's reply may take, as it is sent.
pub const REPLY_BYTES: usize = 64 * 1024 * 1024;

/// Fails a reply that is too large to send.
pub fn ensure_fits(reply: &Value) -> Result<()> {
    ensure!(
        serde_json::to_vec(reply)?.len() <= REPLY_BYTES,
        "response_too_large"
    );
    Ok(())
}

/// Moves the evidence entries' values into one table, each distinct one once. The number that
/// takes a value's place is its index there. A number is moved too, so in the shared form a
/// number is always an index; what is no longer than an index stays.
pub fn share(reply: &mut Value) -> Result<()> {
    let (mut values, mut known) = (Vec::new(), HashMap::new());
    each_value(&mut reply["payload"], |value| {
        let moved = match &*value {
            Value::Null | Value::Bool(_) => false,
            Value::String(text) => text.len() > 16,
            Value::Number(_) | Value::Array(_) | Value::Object(_) => true,
        };
        if moved {
            let index = *known
                .entry(serde_json::to_string(value)?)
                .or_insert_with(|| {
                    values.push(value.take());
                    values.len() - 1
                });
            *value = index.into();
        }
        Ok(())
    })?;
    reply[VALUES] = values.into();
    Ok(())
}

/// Undoes [`share`]. A reply without a table is already plain.
pub fn restore(reply: &mut Value) -> Result<()> {
    let Some(values) = reply.as_object_mut().and_then(|reply| reply.remove(VALUES)) else {
        return Ok(());
    };
    each_value(&mut reply["payload"], |value| {
        if let Value::Number(index) = &*value {
            *value = index
                .as_u64()
                .and_then(|index| values.get(usize::try_from(index).ok()?))
                .context("invalid daemon reply: unknown evidence value")?
                .clone();
        }
        Ok(())
    })
}

/// Visits each field of each evidence entry: of the rule instances, and of their constraints.
fn each_value(payload: &mut Value, mut visit: impl FnMut(&mut Value) -> Result<()>) -> Result<()> {
    fn rows<'a>(value: &'a mut Value, field: &str) -> impl Iterator<Item = &'a mut Value> {
        value
            .get_mut(field)
            .and_then(Value::as_array_mut)
            .into_iter()
            .flatten()
    }
    let mut entries = |row: &mut Value| {
        rows(row, "evidence")
            .filter_map(Value::as_object_mut)
            .flat_map(|entry| entry.values_mut())
            .try_for_each(&mut visit)
    };
    for field in ["instances", "testOnly"] {
        for row in rows(payload, field) {
            entries(row)?;
            rows(row, "constraints").try_for_each(&mut entries)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn reply(basis: &Value, instances: usize) -> Value {
        let entry = |line: usize| {
            json!({"spelling": "run()", "basis": basis, "callId": null, "lines": {"start": line},
                "owner": {"name": "run", "syntaxId": "s"}, "count": 3, "historicalTargets": [],
                "revisionId": "revision:v2:0fcd952bbe57", "exact": true})
        };
        json!({"catchingUp": false, "payload": {
            "counts": {"comparable": instances},
            "instances": (0..instances).map(|n| json!({"rule": "$layers", "referenceCount": 2,
                "evidence": [entry(n), entry(0)],
                "constraints": [{"index": 7, "evidence": [entry(n)]}]})).collect::<Vec<_>>(),
            "testOnly": [{"evidence": [entry(1)]}, {"evidence": []}, {"rule": "$unassigned"}],
            "externalPackages": [{"evidence": [{"path": "Cargo.toml", "line": 3}]}]}})
    }

    /// The printed text is the same too, so the order of the keys is.
    #[test]
    fn a_shared_reply_is_restored_byte_for_byte() {
        let plain = reply(&json!({"producerId": "p", "artifact": "a"}), 3);
        let mut shared = plain.clone();
        share(&mut shared).unwrap();
        let first = &shared["payload"]["instances"][0];
        assert_eq!(first["evidence"][0]["basis"], first["evidence"][1]["basis"]);
        assert!(first["constraints"][0]["evidence"][0]["basis"].is_u64());
        assert_eq!(first["evidence"][0]["spelling"], "run()");
        assert_eq!(first["referenceCount"], 2, "only evidence is shared");
        restore(&mut shared).unwrap();
        assert_eq!(shared.to_string(), plain.to_string());
    }

    #[test]
    fn an_answer_over_the_limit_fits_when_its_evidence_is_shared() {
        let plain = reply(&json!({"proof": "é".repeat(512 * 1024)}), 24);
        let refused = ensure_fits(&plain).unwrap_err();
        assert_eq!(refused.to_string(), "response_too_large");
        let mut shared = plain.clone();
        share(&mut shared).unwrap();
        ensure_fits(&shared).unwrap();
        restore(&mut shared).unwrap();
        assert!(shared == plain);
    }

    #[test]
    fn a_plain_reply_stays_and_a_lost_value_fails() {
        for plain in [
            reply(&json!({}), 1),
            json!({"error": {"code": "invalid_rules"}}),
        ] {
            let mut same = plain.clone();
            restore(&mut same).unwrap();
            assert_eq!(same, plain);
        }
        let mut shared = reply(&json!({}), 1);
        share(&mut shared).unwrap();
        shared[VALUES] = json!([]);
        let lost = restore(&mut shared).unwrap_err();
        assert!(lost.to_string().contains("unknown evidence value"));
    }
}
