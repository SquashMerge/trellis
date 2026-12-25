use super::*;
use crate::rules::access_tests::snapshot;

fn tally(doc: &DocumentInput, sites: &[(Option<Range>, RelationKind)]) -> OwnerCounts {
    let mut work = Work::new(usize::MAX);
    let ranges = RangeIndex::new(
        doc.declarations.iter().map(|d| &d.range),
        &mut work,
        &mut || Ok(()),
    )
    .unwrap();
    let mut counts = OwnerCounts::default();
    for (range, kind) in sites {
        let owner =
            Attribution::at(doc, &ranges, range.as_ref(), &mut work, &mut || Ok(())).unwrap();
        counts.record(owner, *kind);
    }
    counts
}

fn show(doc: &DocumentInput, counts: OwnerCounts, total: usize, budget: usize) -> Result<Value> {
    let mut grouping = ExplanationGroups::new(&Value::Null, Some(doc), budget);
    grouping.counts[0] = counts;
    grouping.pages(
        json!({"instances":[{"referenceCount":total}],"testOnly":[]}),
        0,
        None,
        &mut || Ok(()),
    )
}

#[test]
fn declaration_grouping_skips_parameter_default_owner() {
    let source = "def load(row=query()):\n    return row\n";
    let shot = snapshot(&[("a.py", source)]);
    let doc = &shot.documents[0];
    let start = source.find("query").unwrap();
    let range = Range {
        start,
        end: start + 7,
    };
    let mut work = Work::new(100);
    let ranges = RangeIndex::new(
        doc.declarations.iter().map(|d| &d.range),
        &mut work,
        &mut || Ok(()),
    )
    .unwrap();
    let ordinary = crate::references::owner(
        doc,
        ranges
            .enclosing(range.start, range.end, &mut work, &mut || Ok(()))
            .unwrap(),
    )
    .unwrap();
    assert_eq!(doc.declarations[ordinary].kind, "parameter");

    let counts = tally(doc, &[(Some(range), RelationKind::Call)]);
    let payload = show(doc, counts, 1, 5_000).unwrap();
    let group = &payload["instances"][0]["declarationGroups"]["groups"][0];
    assert_eq!(group["declaration"]["name"], "load");
    assert_eq!(group["declaration"]["stableLookupKey"], "a.py::load");
    assert_eq!(group["referenceCount"], 1);
    assert_eq!(group["kindCounts"]["call"], 1);
}

#[test]
fn endpoint_range_ownership_uses_the_enclosing_declaration() {
    let source = "def outer():\n    def inner():\n        query()\n";
    let shot = snapshot(&[("a.py", source)]);
    let doc = &shot.documents[0];
    let outer = doc
        .declarations
        .iter()
        .find(|d| d.name.as_deref() == Some("outer"))
        .unwrap();
    let start = source.find("query").unwrap();
    let range = Range {
        start,
        end: start + 7,
    };
    let args = json!({"rule":"client","target":doc.key});
    let row = json!({"rule":"client","target":doc.key,"referenceCount":1,"evidence":[{
        "caller":{"syntaxId":outer.syntax_id,"stableLookupKey":"outer-key"}
    }]});
    let mut grouping = ExplanationGroups::new(&args, Some(doc), 5_000);
    grouping
        .record_calls(false, &row, [&range].into_iter(), &mut || Ok(()))
        .unwrap();
    let grouped = grouping
        .pages(
            json!({"instances":[row],"testOnly":[]}),
            0,
            None,
            &mut || Ok(()),
        )
        .unwrap();
    let group = &grouped["instances"][0]["declarationGroups"]["groups"][0];
    assert_eq!(group["referenceCount"], 1);
    assert_eq!(group["declaration"]["name"], "inner");
    assert_eq!(
        group["declaration"]["stableLookupKey"],
        "a.py::outer::inner"
    );
}

#[test]
fn mixed_kind_ties_are_file_owned_unless_one_owner_is_deeper() {
    let mut shot = snapshot(&[(
        "a.py",
        "def load():\n    query()\n\nclass Container:\n    pass\n",
    )]);
    let doc = &mut shot.documents[0];
    let function = doc
        .declarations
        .iter()
        .position(|d| d.kind == "function")
        .unwrap();
    let ty = doc
        .declarations
        .iter()
        .position(|d| d.kind == "type")
        .unwrap();
    doc.declarations[ty].range = doc.declarations[function].range.clone();
    assert_eq!(
        doc.declarations[ty].ancestors.len(),
        doc.declarations[function].ancestors.len()
    );
    assert!(crate::references::owner(doc, vec![function, ty]).is_some());
    let start = doc.file.text.find("query").unwrap();
    let sites = [(
        Some(Range {
            start,
            end: start + 5,
        }),
        RelationKind::Call,
    )];
    for _ in 0..2 {
        let counts = tally(doc, &sites);
        // Pay for the lookup but leave no budget for keys: neither tied owner may use them.
        let budget = 2 * doc.declarations.len() + counts.lookup_work;
        let payload = show(doc, counts, 1, budget).unwrap();
        let group = &payload["instances"][0]["declarationGroups"]["groups"][0];
        assert_eq!(group["attribution"], "file");
        assert_eq!(group["declaration"], Value::Null);
        doc.declarations.reverse();
    }
    let parent = doc.declarations[function].key.clone();
    doc.declarations[ty].ancestors.push(parent);
    let payload = show(doc, tally(doc, &sites), 1, 5_000).unwrap();
    let group = &payload["instances"][0]["declarationGroups"]["groups"][0];
    assert_eq!(group["attribution"], "declaration");
    assert_eq!(
        group["declaration"]["syntaxId"],
        doc.declarations[ty].syntax_id
    );
}

#[test]
fn declaration_grouping_charges_lookup_and_stable_key_work() {
    let source = "struct Store; impl Store { fn load(&self) { query(); } }";
    let shot = snapshot(&[("src/a.rs", source)]);
    let doc = &shot.documents[0];
    let start = source.find("query").unwrap();
    let sites = [(
        Some(Range {
            start,
            end: start + 5,
        }),
        RelationKind::Call,
    )];
    let counts = tally(doc, &sites);
    let lookup = 2 * doc.declarations.len() + counts.lookup_work;
    let failures = [lookup - 1, lookup].map(|limit| {
        show(doc, counts.clone(), 1, limit).err().map(|error| {
            let failure = crate::mcp::architecture::failure(&json!(1), &error);
            assert_eq!(failure["error"]["code"], "bounded_work");
            failure["error"]["message"].as_str().unwrap().to_owned()
        })
    });
    assert!(
        failures[0]
            .as_deref()
            .is_some_and(|message| message.contains("reference owner lookup"))
            && failures[1]
                .as_deref()
                .is_some_and(|message| message.contains("declaration group stable lookup keys")),
        "{failures:?}"
    );
    let payload = show(doc, counts, 1, 5_000).unwrap();
    assert_eq!(
        payload["instances"][0]["declarationGroups"]["groups"][0]["declaration"]["stableLookupKey"],
        "src/a.rs::Store::load"
    );
}

#[test]
fn missing_ranges_and_unknown_ownership_share_the_file_group() {
    let shot = snapshot(&[("a.py", "query()\ndef load():\n    pass\n")]);
    let doc = &shot.documents[0];
    let sites = [
        (None, RelationKind::Call),
        (Some(Range { start: 0, end: 5 }), RelationKind::Type),
        (Some(Range { start: 0, end: 5 }), RelationKind::Reference),
    ];
    let payload = show(doc, tally(doc, &sites), 3, 100).unwrap();
    let summary = &payload["instances"][0]["declarationGroups"];
    assert_eq!(summary["totalGroups"], 1);
    assert_eq!(summary["referenceCount"], 3);
    assert_eq!(summary["omittedReferences"], 0);
    let group = &summary["groups"][0];
    assert_eq!(group["attribution"], "file");
    assert_eq!(group["document"], json!(doc.key));
    assert_eq!(group["declaration"], Value::Null);
    assert_eq!(
        group["kindCounts"],
        json!({"call":1,"type":1,"import":0,"reference":1})
    );
    assert!(show(doc, tally(doc, &sites), 4, 100).is_err());
    let without_ranges = tally(doc, &sites[..1]);
    assert!(show(doc, without_ranges, 1, 0).is_ok());
}

#[test]
fn equal_group_counts_and_start_positions_sort_by_syntax_id() {
    let source = "def first():\n    query()\n\ndef second():\n    query()\n";
    let mut shot = snapshot(&[("a.py", source)]);
    let doc = &mut shot.documents[0];
    let second = doc
        .declarations
        .iter_mut()
        .find(|d| d.name.as_deref() == Some("second"))
        .unwrap();
    second.range.start = 0;
    let sites: Vec<_> = source
        .match_indices("query")
        .map(|(start, name)| {
            (
                Some(Range {
                    start,
                    end: start + name.len(),
                }),
                RelationKind::Call,
            )
        })
        .collect();
    let grouped = show(doc, tally(doc, &sites), 2, 5_000).unwrap();
    let groups = grouped["instances"][0]["declarationGroups"]["groups"]
        .as_array()
        .unwrap();
    assert_eq!(groups.len(), 2);
    assert_eq!(groups[0]["declaration"]["range"]["start"], 0);
    assert_eq!(groups[1]["declaration"]["range"]["start"], 0);
    assert!(
        groups[0]["declaration"]["syntaxId"].as_str().unwrap()
            < groups[1]["declaration"]["syntaxId"].as_str().unwrap()
    );
}

#[test]
fn grouped_counts_cover_unsampled_sites_and_sort_before_paging() {
    let source: String = (0..23)
        .map(|i| format!("fn f{i}() {{ crate::db::query(); crate::db::query(); }}\n"))
        .collect();
    let shot = snapshot(&[
        ("src/lib.rs", "pub mod db; pub mod source;"),
        ("src/source.rs", &source),
        ("src/db.rs", "pub fn query() {}"),
    ]);
    let config = crate::rules::parse(
        "version=1\n[layers.src]\norder=2\npaths=['src/source.rs']\n[layers.db]\norder=1\npaths=['src/db.rs']\n"
    ).unwrap();
    let doc = shot
        .documents
        .iter()
        .find(|doc| doc.key.path == "src/source.rs")
        .unwrap();
    let refs = crate::rules::project_for_rules_with_groups(
        &[&config],
        &shot,
        &[],
        None,
        None,
        &[],
        5,
        Some(&doc.key.path),
        &mut || Ok(()),
    )
    .unwrap();
    let evaluated = crate::rules::evaluate(&config, &shot, &refs, &[], &mut || Ok(())).unwrap();
    let row = evaluated["instances"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| {
            row["target"]["path"] == doc.key.path && row["destination"]["path"] == "src/db.rs"
        })
        .unwrap();
    let mut args =
        json!({"rule":"$layers","target":row["target"],"destination":row["destination"]});
    let run = |args: &Value| {
        let mut grouping = ExplanationGroups::new(args, Some(doc), 100_000);
        let data = crate::rules::evaluate_with_groups(
            &config,
            &shot,
            &refs,
            &[],
            &mut grouping,
            &mut || Ok(()),
        )
        .unwrap();
        assert_eq!(data, evaluated);
        grouping.explain(data, None, &mut || Ok(())).unwrap()
    };
    let first = run(&args);
    assert_eq!(first, run(&args));
    assert_eq!(
        first["instances"][0]["evidence"].as_array().unwrap().len(),
        5
    );
    let summary = &first["instances"][0]["declarationGroups"];
    assert_eq!(summary["referenceCount"], 46);
    assert_eq!(summary["totalGroups"], 23);
    assert_eq!(summary["omittedGroups"], 3);
    assert_eq!(summary["omittedReferences"], 6);
    assert_eq!(summary["nextOffset"], 20);
    args["offset"] = json!(20);
    let second = run(&args);
    let tail = &second["instances"][0]["declarationGroups"];
    assert_eq!(tail["nextOffset"], Value::Null);
    assert_eq!(tail["totalGroups"], 23);
    assert_eq!(tail["omittedReferences"], 40);
    let names = [summary, tail]
        .into_iter()
        .flat_map(|page| page["groups"].as_array().unwrap())
        .map(|group| {
            assert_eq!(group["referenceCount"], 2);
            assert_eq!(group["kindCounts"]["call"], 2);
            group["declaration"]["name"].as_str().unwrap()
        })
        .collect::<Vec<_>>();
    assert_eq!(names, (0..23).map(|i| format!("f{i}")).collect::<Vec<_>>());
}

#[test]
fn declaration_groups_include_unresolved_sites_of_each_role() {
    let source = "fn load() { crate::missing::foo(); crate::missing::bar(); }\n\
                  #[test]\nfn fixture() { crate::missing::foo(); }\n";
    let shot = snapshot(&[("src/lib.rs", source)]);
    let config = crate::rules::parse("version=1\n[layers.app]\norder=1\npaths=['src/**']").unwrap();
    let doc = &shot.documents[0];
    let refs = crate::rules::project_for_rules_with_groups(
        &[&config],
        &shot,
        &[],
        None,
        None,
        &[],
        5,
        Some(&doc.key.path),
        &mut || Ok(()),
    )
    .unwrap();
    let source = &refs.data["unresolved"][0]["source"];
    let args = json!({"rule":"$layers","target":source});
    let mut grouping = ExplanationGroups::new(&args, Some(doc), 20_000);
    let evaluated =
        crate::rules::evaluate_with_groups(&config, &shot, &refs, &[], &mut grouping, &mut || {
            Ok(())
        })
        .unwrap();
    let explained = grouping.explain(evaluated, None, &mut || Ok(())).unwrap();
    for (field, owner, total) in [("instances", "load", 2), ("testOnly", "fixture", 1)] {
        let row = &explained[field][0];
        assert_eq!(row["destination"], Value::Null);
        let summary = &row["declarationGroups"];
        assert_eq!(summary["referenceCount"], total);
        assert_eq!(summary["totalGroups"], 1);
        assert_eq!(summary["groups"][0]["declaration"]["name"], owner);
        assert_eq!(summary["groups"][0]["kindCounts"]["call"], total);
    }
}

/// #1886: a site in an unnamed `function` belongs to what is around that `function`, or to a
/// name in it, as before the `function` was a declaration.
#[test]
fn a_site_in_an_unnamed_function_keeps_its_owner_and_group() {
    for (source, owner, key) in [
        (
            "function run() { each(function () { query(); }); }\n",
            "run",
            "a.js::run",
        ),
        (
            "(function () { const view = [query()]; })();\n",
            "view",
            "a.js::view",
        ),
        (
            "(function () { each(function () { const view = [query()]; }); })();\n",
            "view",
            "a.js::view",
        ),
    ] {
        let shot = snapshot(&[("a.js", source)]);
        let doc = &shot.documents[0];
        let start = source.find("query").unwrap();
        let range = Range {
            start,
            end: start + 7,
        };
        let around = doc
            .declarations
            .iter()
            .enumerate()
            .filter(|(_, d)| d.range.start <= range.start && range.end <= d.range.end)
            .map(|(index, _)| index)
            .collect();
        let site = crate::references::owner(doc, around).unwrap();
        assert_eq!(doc.declarations[site].name.as_deref(), Some(owner));
        let counts = tally(doc, &[(Some(range), RelationKind::Call)]);
        let payload = show(doc, counts, 1, 5_000).unwrap();
        let group = &payload["instances"][0]["declarationGroups"]["groups"][0];
        assert_eq!(group["declaration"]["name"], owner, "{source}");
        assert_eq!(group["declaration"]["stableLookupKey"], key, "{source}");
    }
}
