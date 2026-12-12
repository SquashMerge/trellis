//! Opt-in grouping of complete, selected rule evidence, never of its public samples.
use crate::native_evidence::{Declaration, Range};
use crate::references::Snapshot;
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

const GROUP_LIMIT: usize = 20;

// Sort the complete population before applying the response bound. Unknown/file
// ownership follows known source positions when counts tie.
fn sort_groups(groups: &mut [Value]) {
    groups.sort_by(|a, b| {
        b["referenceCount"]
            .as_u64()
            .cmp(&a["referenceCount"].as_u64())
            .then_with(|| {
                a["declaration"]["range"]["start"]
                    .as_u64()
                    .unwrap_or(u64::MAX)
                    .cmp(
                        &b["declaration"]["range"]["start"]
                            .as_u64()
                            .unwrap_or(u64::MAX),
                    )
            })
            .then_with(|| {
                a["declaration"]["syntaxId"]
                    .as_str()
                    .cmp(&b["declaration"]["syntaxId"].as_str())
            })
            .then_with(|| a["document"].to_string().cmp(&b["document"].to_string()))
    });
}

fn eligible_owner(declaration: &Declaration) -> bool {
    match declaration.kind.as_str() {
        "function" | "method" | "type" => true,
        "namespace" | "implementation" | "alias" | "variable" => declaration
            .ancestors
            .iter()
            .all(|key| matches!(key.kind.as_str(), "module" | "namespace")),
        _ => false,
    }
}

/// Group each site by the smallest eligible enclosing declaration. The public
/// evidence owner is independent of grouping and can be a parameter, local or field.
pub(crate) fn group_declarations(
    payload: &mut Value,
    snapshot: &Snapshot,
    offset: u64,
    limit: Option<usize>,
    check: &mut (impl FnMut() -> Result<()> + Send),
) -> Result<()> {
    use crate::references::{
        RangeIndex,
        work::{self, Work},
    };
    let mut work = Work::new(work::rules_limit(
        snapshot.documents.len(),
        work::snapshot_bytes(snapshot, check)?,
    ));
    let selected_documents: BTreeSet<String> = ["instances", "testOnly"]
        .into_iter()
        .filter_map(|field| payload[field].as_array())
        .flatten()
        .filter_map(|row| row["evidence"].as_array())
        .flatten()
        .map(|evidence| evidence["document"].to_string())
        .collect();
    let mut documents = BTreeMap::new();
    for doc in &snapshot.documents {
        check()?;
        let document = json!(doc.key).to_string();
        if !selected_documents.contains(&document) {
            continue;
        }
        let ranges = RangeIndex::new(doc.declarations.iter().map(|d| &d.range), &mut work, check)?;
        let keys = crate::references::callers::lookup_keys(doc, check)?;
        let newlines: Vec<_> = doc
            .file
            .text
            .bytes()
            .enumerate()
            .filter_map(|(i, b)| (b == b'\n').then_some(i))
            .collect();
        // Keep the same indices as the interval lookup.
        let mut declarations = Vec::with_capacity(doc.declarations.len());
        for d in &doc.declarations {
            check()?;
            if !eligible_owner(d) {
                declarations.push(None);
                continue;
            }
            let names: Vec<_> = d
                .ancestors
                .iter()
                .filter_map(|key| key.name.as_deref())
                .chain(d.name.as_deref())
                .collect();
            declarations.push(Some(json!({
                "syntaxId": d.syntax_id, "stableLookupKey": keys.get(&d.syntax_id),
                "name": d.name, "qualifiedName": names.join("::"),
                "document": doc.key, "range": d.range,
                "lines": {
                    "start": newlines.partition_point(|&p| p < d.range.start) + 1,
                    "end": newlines.partition_point(|&p| p < d.range.end.saturating_sub(1)) + 1
                }
            })));
        }
        documents.insert(document, (doc, ranges, declarations));
    }
    let limit = limit.unwrap_or(GROUP_LIMIT).min(GROUP_LIMIT);
    let mut max_groups = 0;
    for field in ["instances", "testOnly"] {
        for row in payload[field].as_array_mut().into_iter().flatten() {
            let mut groups: BTreeMap<String, Value> = BTreeMap::new();
            let mut total = 0usize;
            for evidence in row["evidence"]
                .as_array()
                .context("store_unavailable: evidence")?
            {
                check()?;
                let Some(kind) = evidence["relationKind"].as_str() else {
                    continue;
                };
                let document = &evidence["document"];
                // A site without a range cannot establish the nearest eligible owner.
                let declaration = if let (Some((doc, ranges, declarations)), Some(range)) = (
                    documents.get(&document.to_string()),
                    evidence.get("range").filter(|range| !range.is_null()),
                ) {
                    let range: Range = serde_json::from_value(range.clone())
                        .context("store_unavailable: grouped rule evidence range")?;
                    let mut candidates =
                        ranges.enclosing(range.start, range.end, &mut work, check)?;
                    candidates.retain(|&index| declarations[index].is_some());
                    crate::references::owner(doc, candidates)
                        .and_then(|index| declarations[index].as_ref())
                        .unwrap_or(&Value::Null)
                } else {
                    &Value::Null
                };
                // Identity includes document and syntax ID/range, never just the name.
                let key = json!([document, declaration["syntaxId"]]).to_string();
                let group = groups.entry(key).or_insert_with(|| {
                    json!({
                        "attribution": if declaration.is_null() { "file" } else { "declaration" },
                        "document": document, "declaration": declaration,
                        "destination": row["destination"], "destinationLayer": row["destinationLayer"],
                        "referenceCount": 0,
                        "kindCounts": {"call":0,"type":0,"import":0,"reference":0}
                    })
                });
                group["referenceCount"] = json!(group["referenceCount"].as_u64().unwrap() + 1);
                group["kindCounts"][kind] = json!(
                    group["kindCounts"][kind]
                        .as_u64()
                        .context("store_unavailable: reference kind")?
                        + 1
                );
                total += 1;
            }
            ensure!(
                row["referenceCount"].as_u64() == Some(total as u64),
                "store_unavailable: incomplete grouped rule evidence"
            );
            let group_count = groups.len();
            max_groups = max_groups.max(group_count);
            let mut groups: Vec<_> = groups.into_values().collect();
            sort_groups(&mut groups);
            let start = offset.min(group_count as u64) as usize;
            let end = (start + limit).min(group_count);
            let groups = &groups[start..end];
            let shown: u64 = groups
                .iter()
                .map(|g| g["referenceCount"].as_u64().unwrap())
                .sum();
            row["declarationGroups"] = json!({
                "groups": groups, "groupLimit": GROUP_LIMIT,
                "offset": offset, "nextOffset": (end < group_count).then_some(end),
                "totalGroups": group_count, "omittedGroups": group_count - groups.len(),
                "referenceCount": total, "omittedReferences": total as u64 - shown
            });
        }
    }
    ensure!(offset <= max_groups as u64, "range_too_large: group offset");
    let next = offset + limit as u64;
    payload["page"] = json!({"offset":offset,"nextOffset":(next < max_groups as u64).then_some(next),"total":max_groups});
    payload["groupBy"] = json!("declaration");
    Ok(())
}

/// Copy only the extension from the complete replay; never publish replay witnesses
/// or descriptors. Fail closed if it did not cover the same rule rows and counts.
pub(crate) fn attach_declaration_groups(
    payload: &mut Value,
    replay: &mut Value,
    check: &mut (impl FnMut() -> Result<()> + Send),
) -> Result<()> {
    for field in ["instances", "testOnly"] {
        let rows = payload[field]
            .as_array_mut()
            .context("store_unavailable: default rule rows absent")?;
        let grouped = replay[field]
            .as_array_mut()
            .context("store_unavailable: grouped rule rows absent")?;
        ensure!(
            rows.len() == grouped.len(),
            "store_unavailable: grouped rule row mismatch"
        );
        for (row, grouped) in rows.iter_mut().zip(grouped) {
            check()?;
            ensure!(
                [
                    "rule",
                    "target",
                    "destination",
                    "referenceCount",
                    "kindCounts",
                    "status",
                    "constraints"
                ]
                .iter()
                .all(|key| row[*key] == grouped[*key]),
                "store_unavailable: grouped rule row mismatch"
            );
            row["declarationGroups"] = grouped["declarationGroups"].take();
        }
    }
    payload["groupBy"] = replay["groupBy"].take();
    payload["page"] = replay["page"].take();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn group_order_prefers_count_then_position_then_identity_before_truncation() {
        let mut groups: Vec<_> = (0..23)
            .map(|i| {
                json!({"document":"src/a.rs", "referenceCount":1,
                "declaration":{"range":{"start":i},"syntaxId":format!("sid:{i:02}")}})
            })
            .collect();
        groups[22]["referenceCount"] = json!(9);
        groups[21]["declaration"]["range"]["start"] = json!(0);
        groups[21]["declaration"]["syntaxId"] = json!("sid:00a");
        let mut reversed = groups.clone();
        reversed.reverse();
        sort_groups(&mut groups);
        sort_groups(&mut reversed);
        assert_eq!(groups, reversed);
        assert_eq!(groups[0]["referenceCount"], 9);
        assert_eq!(groups[1]["declaration"]["syntaxId"], "sid:00");
        assert_eq!(groups[2]["declaration"]["syntaxId"], "sid:00a");
        groups.truncate(GROUP_LIMIT);
        assert_eq!(groups.len(), 20);
        assert_eq!(groups[0]["declaration"]["syntaxId"], "sid:22");
    }

    #[test]
    fn declaration_grouping_skips_parameter_default_owner() {
        let source = "def load(row=query()):\n    return row\n";
        let snapshot = crate::rules::access_tests::snapshot(&[("a.py", source)]);
        let doc = &snapshot.documents[0];
        let parameter = doc
            .declarations
            .iter()
            .find(|d| d.kind == "parameter" && d.name.as_deref() == Some("row"))
            .unwrap();
        let start = source.find("query").unwrap();
        assert!(parameter.range.start <= start && start + 7 <= parameter.range.end);
        let mut payload = json!({"instances":[{
            "referenceCount":1,"destination":null,"destinationLayer":null,
            "evidence":[{
                "document":doc.key,"relationKind":"call","range":{"start":start,"end":start+7},
                "owner":{"syntaxId":parameter.syntax_id,"stableLookupKey":"a.py::load::row"}
            }]
        }],"testOnly":[]});
        group_declarations(&mut payload, &snapshot, 0, None, &mut || Ok(())).unwrap();
        let group = &payload["instances"][0]["declarationGroups"]["groups"][0];
        assert_eq!(group["declaration"]["name"], "load");
        assert_eq!(group["declaration"]["stableLookupKey"], "a.py::load");
        assert_eq!(group["referenceCount"], 1);
        assert_eq!(group["kindCounts"]["call"], 1);
    }

    #[test]
    fn endpoint_range_ownership_prefers_nested_declaration_without_borrowing_caller_identity() {
        let source = "def outer():\n    def inner():\n        query()\n";
        let snapshot = crate::rules::access_tests::snapshot(&[("a.py", source)]);
        let doc = &snapshot.documents[0];
        let outer = doc
            .declarations
            .iter()
            .find(|d| d.name.as_deref() == Some("outer"))
            .unwrap();
        let start = source.find("query").unwrap();
        let mut payload = json!({"instances":[{
            "referenceCount":1,"destination":null,"destinationLayer":null,
            "evidence":[{
                "document":doc.key,"relationKind":"call","range":{"start":start,"end":start+7},
                "caller":{"syntaxId":outer.syntax_id,"stableLookupKey":"outer-key"}
            }]
        }],"testOnly":[]});
        group_declarations(&mut payload, &snapshot, 0, None, &mut || Ok(())).unwrap();
        let group = &payload["instances"][0]["declarationGroups"]["groups"][0];
        assert_eq!(group["declaration"]["name"], "inner");
        assert_eq!(
            group["declaration"]["stableLookupKey"],
            "a.py::outer::inner"
        );
        assert_eq!(group["referenceCount"], 1);
    }

    #[test]
    fn missing_ranges_group_under_the_document_even_with_an_owner() {
        let snapshot = crate::rules::access_tests::snapshot(&[("a.py", "def load():\n    pass\n")]);
        let doc = &snapshot.documents[0];
        let owner = doc
            .declarations
            .iter()
            .find(|d| d.kind == "function")
            .unwrap();
        let mut payload = json!({"instances":[{
            "referenceCount":1,"destination":null,"destinationLayer":null,
            "evidence":[{"document":doc.key,"relationKind":"call",
                         "owner":{"syntaxId":owner.syntax_id}}]
        }],"testOnly":[{
            "referenceCount":1,"destination":null,"destinationLayer":null,
            "evidence":[{"document":doc.key,"relationKind":"reference","range":null}]
        }]});
        group_declarations(&mut payload, &snapshot, 0, None, &mut || Ok(())).unwrap();
        for (field, kind) in [("instances", "call"), ("testOnly", "reference")] {
            let summary = &payload[field][0]["declarationGroups"];
            assert_eq!(summary["totalGroups"], 1);
            assert_eq!(summary["omittedReferences"], 0);
            let group = &summary["groups"][0];
            assert_eq!(group["attribution"], "file");
            assert_eq!(group["document"], json!(doc.key));
            assert_eq!(group["declaration"], Value::Null);
            assert_eq!(group["referenceCount"], 1);
            assert_eq!(group["kindCounts"][kind], 1);
        }
    }

    #[test]
    fn unknown_ownership_is_counted_once_and_incomplete_evidence_is_an_error() {
        let snapshot =
            crate::rules::access_tests::snapshot(&[("a.py", "query()\ndef a():\n    pass\n")]);
        let document = json!(snapshot.documents[0].key);
        let mut payload = json!({"instances":[{"referenceCount":3,
            "destination":null,"destinationLayer":null,
            "evidence":[
                {"document":document,"range":{"start":0,"end":7},"relationKind":"call"},
                {"document":document,"range":{"start":0,"end":5},"relationKind":"type"},
                {"document":document,"range":{"start":0,"end":5},"relationKind":"reference"}
            ]}],"testOnly":[]});
        let original = payload.clone();
        group_declarations(&mut payload, &snapshot, 0, None, &mut || Ok(())).unwrap();
        let summary = &payload["instances"][0]["declarationGroups"];
        assert_eq!(summary["totalGroups"], 1);
        assert_eq!(summary["referenceCount"], 3);
        assert_eq!(summary["groups"][0]["declaration"], Value::Null);
        assert_eq!(summary["groups"][0]["attribution"], "file");
        assert_eq!(
            summary["groups"][0]["kindCounts"],
            json!({"call":1,"type":1,"import":0,"reference":1})
        );
        let mut incomplete = original;
        incomplete["instances"][0]["referenceCount"] = json!(4);
        assert!(group_declarations(&mut incomplete, &snapshot, 0, None, &mut || Ok(())).is_err());
    }

    #[test]
    fn complete_projection_has_exact_explicit_group_omission_totals() {
        let source: String = (0..23)
            .map(|i| format!("fn f{i}() {{ crate::db::query(); crate::db::query(); }}\n"))
            .collect();
        let snapshot = crate::rules::access_tests::snapshot(&[
            ("src/lib.rs", "pub mod db; pub mod source;"),
            ("src/source.rs", &source),
            ("src/db.rs", "pub fn query() {}"),
        ]);
        let config = crate::rules::parse(
            "version=1\n[layers.src]\norder=2\npaths=['src/source.rs']\n[layers.db]\norder=1\npaths=['src/db.rs']\n"
        ).unwrap();
        let refs = crate::rules::project_for_rules(
            &[&config],
            &snapshot,
            &[],
            None,
            None,
            &[],
            crate::references::COMPLETE_EVIDENCE,
            &mut || Ok(()),
        )
        .unwrap();
        // Establish successful complete replay before reducing its site budget.
        #[cfg(feature = "test-support")]
        {
            let _guard = crate::references::set_site_limit_for_tests(1);
            let error = crate::rules::project_for_rules(
                &[&config],
                &snapshot,
                &[],
                None,
                None,
                &[],
                crate::references::COMPLETE_EVIDENCE,
                &mut || Ok(()),
            )
            .unwrap_err();
            assert!(format!("{error:#}").contains("bounded_work"));
        }
        let evaluated =
            crate::rules::evaluate(&config, &snapshot, &refs, &[], &mut || Ok(())).unwrap();
        let row = evaluated["instances"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["target"]["path"] == "src/source.rs")
            .unwrap()
            .clone();
        let mut explained = crate::rules::explain(
            evaluated.clone(),
            "$layers",
            &row["target"],
            Some(&row["destination"]),
            &mut || Ok(()),
        )
        .unwrap();
        group_declarations(&mut explained, &snapshot, 0, None, &mut || Ok(())).unwrap();
        let summary = &explained["instances"][0]["declarationGroups"];
        assert_eq!(summary["referenceCount"], 46);
        assert_eq!(summary["totalGroups"], 23);
        assert_eq!(summary["omittedGroups"], 3);
        assert_eq!(summary["omittedReferences"], 6);
        assert_eq!(summary["groups"].as_array().unwrap().len(), 20);
        assert!(
            summary["groups"]
                .as_array()
                .unwrap()
                .iter()
                .all(|g| { g["referenceCount"] == 2 && g["kindCounts"]["call"] == 2 })
        );
        let mut repeat = crate::rules::explain(
            evaluated,
            "$layers",
            &row["target"],
            Some(&row["destination"]),
            &mut || Ok(()),
        )
        .unwrap();
        let mut second = repeat.clone();
        group_declarations(&mut repeat, &snapshot, 0, None, &mut || Ok(())).unwrap();
        assert_eq!(repeat, explained);
        assert_eq!(summary["nextOffset"], 20);
        group_declarations(&mut second, &snapshot, 20, Some(20), &mut || Ok(())).unwrap();
        let tail = &second["instances"][0]["declarationGroups"];
        assert_eq!(tail["nextOffset"], Value::Null);
        assert_eq!(tail["totalGroups"], 23);
        assert_eq!(tail["omittedReferences"], 40);
        let names = [summary, tail]
            .into_iter()
            .flat_map(|page| page["groups"].as_array().unwrap())
            .map(|group| group["declaration"]["name"].as_str().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(names, (0..23).map(|i| format!("f{i}")).collect::<Vec<_>>());
    }
}
