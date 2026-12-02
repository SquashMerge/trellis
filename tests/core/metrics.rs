use trellis::metrics::{self, Accumulator, MetricsMemo, SourceInput};
use trellis::native_evidence::{
    Call, Declaration, DeclarationRole, DocumentKey, Header, Key, Range,
};

fn declaration(lang: &str, len: usize) -> Declaration {
    Declaration {
        role: DeclarationRole::Production,
        syntax_id: "sid:v1:test".into(),
        document: DocumentKey {
            source_set_id: "set".into(),
            language: lang.into(),
            path: "example".into(),
        }
        .into(),
        revision_id: "rev".into(),
        kind: "function".into(),
        name: Some("calc".into()),
        lookup_key: None,
        ancestors: vec![],
        key: Key {
            kind: "function".into(),
            name: Some("calc".into()),
            signature: None,
            ordinal: 0,
        },
        range: Range { start: 0, end: len },
        name_range: None,
        header: Header {
            kind: "function".into(),
            name: Some("calc".into()),
            modifiers: vec![],
            type_parameters: vec![],
            parameters: vec![],
            result_type: None,
            bases: vec![],
        },
        provenance_id: "test".into(),
    }
}
fn fixture(lang: &str) -> &'static str {
    match lang {
        "java" => include_str!("../fixtures/metrics/java/Example.java"),
        "python" => include_str!("../fixtures/metrics/python/example.py"),
        "javascript" => include_str!("../fixtures/metrics/javascript/example.js"),
        "rust" => include_str!("../fixtures/metrics/rust/example.rs"),
        _ => unreachable!(),
    }
}
#[test]
fn four_grammars_hand_checked_branches_and_fan_in() {
    for lang in ["java", "python", "javascript", "rust"] {
        let src = fixture(lang);
        let rows = metrics::compute(
            lang,
            src,
            &[declaration(lang, src.trim_end().len())],
            &[],
            &[],
            &mut || Ok(()),
        )
        .unwrap();
        assert_eq!(rows.len(), 1, "{lang}");
        assert_eq!(
            rows[0].metrics.cyclomatic,
            if lang == "rust" { 4 } else { 5 },
            "{lang}"
        );
        assert_eq!(rows[0].metrics.fan_in.value, None);
        assert_eq!(rows[0].metrics.fan_out, 0);
        assert_eq!(
            rows,
            metrics::compute(
                lang,
                src,
                &[declaration(lang, src.trim_end().len())],
                &[],
                &[],
                &mut || Ok(())
            )
            .unwrap()
        );
    }
}
#[test]
fn malformed_source_is_partial_even_outside_a_callable() {
    let text = "def calc():\n    return 1\ninvalid = (\n";
    let rows = metrics::compute(
        "python",
        text,
        &[declaration("python", 24)],
        &[],
        &[],
        &mut || Ok(()),
    )
    .unwrap();
    assert_eq!(rows.len(), 1);
}
#[test]
fn a_callable_whose_body_the_parser_lost_is_unmeasured_not_corrupt() {
    // The declaration covers bytes with no callable left in the recovered tree.
    let text = "def calc(:\n    return 1\n";
    let rows = metrics::compute(
        "python",
        text,
        &[declaration("python", text.len())],
        &[],
        &[],
        &mut || Ok(()),
    )
    .unwrap();
    assert_eq!(rows.len(), 1);
}
#[test]
fn cancelled_parse_never_enters_memo() {
    let src = fixture("rust");
    let mut memo = MetricsMemo::new(1024);
    let mut first = true;
    let input = || SourceInput {
        language: "rust",
        path: "example",
        content_hash: "hash",
        text: src,
    };
    let err = metrics::compute_memoized(
        &mut memo,
        input(),
        &[declaration("rust", src.len())],
        &[],
        &[],
        &mut || {
            if first {
                first = false;
                Ok(())
            } else {
                anyhow::bail!("cancelled")
            }
        },
    )
    .unwrap_err();
    assert!(err.to_string().contains("cancelled"));
    assert_eq!(memo.len(), 0);
    metrics::compute_memoized(
        &mut memo,
        input(),
        &[declaration("rust", src.len())],
        &[],
        &[],
        &mut || Ok(()),
    )
    .unwrap();
    assert_eq!(memo.len(), 1);
}
#[test]
fn checked_serialization_rejects_last_row_atomically() {
    let rows = vec!["a"; 100];
    let full = metrics::serialize_checked(&rows, 4096, &mut || Ok(())).unwrap();
    assert!(
        metrics::serialize_checked(&rows, full.len() - 1, &mut || Ok(()))
            .unwrap_err()
            .to_string()
            .contains("response_too_large")
    );
}

#[test]
fn completed_memo_rebinds_native_identity_and_call_sites() {
    let src = fixture("java");
    let mut memo = MetricsMemo::new(1024 * 1024);
    let mut first = declaration("java", src.trim_end().len());
    let rows = metrics::compute_memoized(
        &mut memo,
        SourceInput {
            language: "java",
            path: "example",
            content_hash: "same",
            text: src,
        },
        &[first.clone()],
        &[],
        &[],
        &mut || Ok(()),
    )
    .unwrap();
    std::sync::Arc::make_mut(&mut first.document).path = "elsewhere.java".into();
    first.syntax_id = "sid:v1:other".into();
    first.role = DeclarationRole::Test;
    let call = Call {
        id: "occ:v2:test".into(),
        owner_syntax_id: first.syntax_id.clone(),
        ordinal: 0,
        document: first.document.clone(),
        revision_id: "other".into(),
        range: Range { start: 0, end: 1 },
        callee_range: None,
        spelling: Some("calc".into()),
        region_ids: vec![],
        provenance_id: "test".into(),
    };
    let rebound = metrics::compute_memoized(
        &mut memo,
        SourceInput {
            language: "java",
            path: "example",
            content_hash: "same",
            text: src,
        },
        &[first],
        &[call],
        &[],
        &mut || Ok(()),
    )
    .unwrap();
    assert_eq!(memo.len(), 1);
    assert_eq!(rows[0].metrics.fan_out, 0);
    assert_eq!(rebound[0].metrics.fan_out, 1);
    assert_eq!(rebound[0].metrics.cognitive, rows[0].metrics.cognitive);
    assert_eq!(rebound[0].path, "elsewhere.java");
    assert_eq!(rebound[0].sid, "sid:v1:other");
    assert_eq!(rows[0].role, DeclarationRole::Production);
    assert_eq!(rebound[0].role, DeclarationRole::Test);
}
#[test]
fn declaration_fold_is_exact_and_empty_leaves_are_null() {
    let src = fixture("python");
    let score = metrics::compute(
        "python",
        src,
        &[declaration("python", src.trim_end().len())],
        &[],
        &[],
        &mut || Ok(()),
    )
    .unwrap()
    .remove(0)
    .metrics;
    let mut fold = Accumulator::default();
    assert_eq!(
        fold.project("mean", &["cyclomatic", "halstead", "fanIn"])
            .unwrap()["cyclomatic"],
        serde_json::Value::Null
    );
    assert_eq!(
        fold.project("sum", &["halstead"]).unwrap()["halstead"]["volume"],
        serde_json::Value::Null
    );
    fold.push(&score).unwrap();
    fold.push(&score).unwrap();
    assert_eq!(fold.count(), 2);
    assert_eq!(
        fold.project("sum", &["cyclomatic"]).unwrap()["cyclomatic"],
        10
    );
    assert_eq!(
        fold.project("mean", &["cyclomatic"]).unwrap()["cyclomatic"],
        5.0
    );
    assert!(fold.project("sum", &["fanIn"]).unwrap()["fanIn"]["value"].is_null());
}

#[test]
fn hand_checked_python_halstead_lines_and_derived_values() {
    let src = "def calc(x):\n    # note\n    return x + 1\n";
    let m = metrics::compute(
        "python",
        src,
        &[declaration("python", src.len())],
        &[],
        &[],
        &mut || Ok(()),
    )
    .unwrap()
    .remove(0)
    .metrics;
    assert_eq!(
        (
            m.loc,
            m.sloc,
            m.comment_lines,
            m.cyclomatic,
            m.exits.returns
        ),
        (3, 2, 1, 1, 1)
    );
    assert_eq!(
        (
            m.halstead.n1,
            m.halstead.n2,
            m.halstead.total_operators,
            m.halstead.total_operands
        ),
        (2, 2, 2, 2)
    );
    assert_eq!((m.halstead.vocabulary, m.halstead.length), (4, 4));
    assert_eq!(m.halstead.volume, 8.0);
    assert_eq!(m.halstead.difficulty, 1.0);
    assert_eq!(m.halstead.effort, 8.0);
    assert_eq!(m.halstead.estimated_bugs, 0.002667);
    assert_eq!(m.maintainability_index, 83.134143);
}

#[test]
fn memo_does_not_publish_after_bind_cancellation() {
    let src = fixture("python");
    let mut memo = MetricsMemo::new(1024 * 1024);
    let mut checks = 0;
    let baseline = metrics::compute(
        "python",
        src,
        &[declaration("python", src.len())],
        &[],
        &[],
        &mut || {
            checks += 1;
            Ok(())
        },
    )
    .unwrap();
    assert!(!baseline.is_empty());
    let mut observed = 0;
    let result = metrics::compute_memoized(
        &mut memo,
        SourceInput {
            language: "python",
            path: "example",
            content_hash: "h",
            text: src,
        },
        &[declaration("python", src.len())],
        &[],
        &[],
        &mut || {
            observed += 1;
            if observed > checks {
                anyhow::bail!("cancelled")
            }
            Ok(())
        },
    );
    assert!(result.unwrap_err().to_string().contains("cancelled"));
    assert_eq!(memo.len(), 0);
}

#[test]
fn serialization_preserves_deadline_reason_at_last_row() {
    let rows = ["a", "b", "c"];
    let mut checked = 0;
    let err = metrics::serialize_checked(&rows, 1024, &mut || {
        checked += 1;
        if checked >= 3 {
            anyhow::bail!("deadline_exceeded")
        }
        Ok(())
    })
    .unwrap_err();
    assert_eq!(err.to_string(), "deadline_exceeded");
}

#[test]
fn grammar_decisions_defaults_and_exits() {
    let cases = [
        (
            "java",
            "class C { int calc(int x) { if (x > 0) return x; else return 0; } }",
            2,
            2,
            0,
        ),
        (
            "python",
            "def calc(x):\n    match x:\n        case 1:\n            return 1\n        case _:\n            return 0\n",
            2,
            2,
            0,
        ),
        (
            "javascript",
            "function calc(x) { if (x > 0) return 1; else if (x < 0) return -1; else return 0; }",
            3,
            3,
            0,
        ),
        (
            "rust",
            "fn calc(x: i32) -> i32 { if x > 0 { return x; } else { return 0; } }",
            2,
            2,
            0,
        ),
    ];
    for (language, source, cc, returns, throws) in cases {
        let score = metrics::compute(
            language,
            source,
            &[declaration(language, source.len())],
            &[],
            &[],
            &mut || Ok(()),
        )
        .unwrap()
        .remove(0)
        .metrics;
        assert_eq!(score.cyclomatic, cc, "{language}");
        assert_eq!(score.exits.returns, returns, "{language}");
        assert_eq!(score.exits.throws, throws, "{language}");
    }
}

#[test]
fn only_unqualified_calls_are_syntactic_self_recursion() {
    let src = "def calc(x):\n    calc(x)\n    obj.calc(x)\n    calc(x)\n";
    let positions = [
        src.find("    calc(").unwrap() + 4,
        src.find("    obj.calc(").unwrap() + 8,
        src.rfind("    calc(").unwrap() + 4,
    ];
    let calls: Vec<_> = positions
        .into_iter()
        .enumerate()
        .map(|(ordinal, start)| Call {
            id: format!("occ:v2:{ordinal}"),
            owner_syntax_id: "sid:v1:test".into(),
            ordinal,
            document: declaration("python", src.len()).document,
            revision_id: "rev".into(),
            range: Range {
                start,
                end: start + 7,
            },
            callee_range: Some(Range {
                start,
                end: start + 4,
            }),
            spelling: Some("calc".into()),
            region_ids: vec![],
            provenance_id: "test".into(),
        })
        .collect();
    let m = metrics::compute(
        "python",
        src,
        &[declaration("python", src.len())],
        &calls,
        &[],
        &mut || Ok(()),
    )
    .unwrap()
    .remove(0)
    .metrics;
    assert_eq!(m.fan_out, 3);
    assert_eq!(m.cognitive, 2);
}

#[test]
fn boolean_runs_charge_each_operator_but_one_cognitive_per_run() {
    let cases = [
        (
            "java",
            "class C { boolean calc(boolean a, boolean b, boolean c) { return a && b && c; } }",
        ),
        ("python", "def calc(a, b, c):\n    return a and b and c\n"),
        ("javascript", "function calc(a,b,c) { return a && b && c; }"),
        (
            "rust",
            "fn calc(a: bool, b: bool, c: bool) -> bool { a && b && c }",
        ),
    ];
    for (lang, source) in cases {
        let m = metrics::compute(
            lang,
            source,
            &[declaration(lang, source.len())],
            &[],
            &[],
            &mut || Ok(()),
        )
        .unwrap()
        .remove(0)
        .metrics;
        assert_eq!(m.cyclomatic, 3, "{lang}");
        assert_eq!(m.cognitive, 1, "{lang}");
    }
}

#[test]
fn rust_try_and_valued_break_are_not_branches_or_labeled_jumps() {
    let src =
        "fn calc(x: Result<i32, ()>) -> Result<i32, ()> { let y = x?; loop { break y; } Ok(y) }";
    let m = metrics::compute(
        "rust",
        src,
        &[declaration("rust", src.len())],
        &[],
        &[],
        &mut || Ok(()),
    )
    .unwrap()
    .remove(0)
    .metrics;
    assert_eq!(m.cyclomatic, 2);
    assert_eq!(m.cognitive, 1);
    assert_eq!(m.exits.returns, 0);
}

#[test]
fn strings_that_resemble_comments_do_not_add_comment_lines() {
    for (lang, source) in [
        (
            "java",
            r#"class C { String calc() { return "// not comment"; } }"#,
        ),
        (
            "python",
            r##"def calc():
    return "# not comment"
"##,
        ),
        ("javascript", "function calc() { return `// not comment`; }"),
        ("rust", r#"fn calc() -> &'static str { "// not comment" }"#),
    ] {
        let m = metrics::compute(
            lang,
            source,
            &[declaration(lang, source.len())],
            &[],
            &[],
            &mut || Ok(()),
        )
        .unwrap()
        .remove(0)
        .metrics;
        assert_eq!(m.comment_lines, 0, "{lang}");
    }
}

#[test]
fn else_if_continuation_is_flat_not_nested() {
    let source =
        "function calc(x) { if (x > 0) return 1; else if (x < 0) return -1; else return 0; }";
    let score = metrics::compute(
        "javascript",
        source,
        &[declaration("javascript", source.len())],
        &[],
        &[],
        &mut || Ok(()),
    )
    .unwrap()
    .remove(0)
    .metrics;
    assert_eq!(score.cyclomatic, 3);
    assert_eq!(score.cognitive, 3);
}

#[test]
fn native_else_if_chains_charge_only_one_flat_increment_per_continuation() {
    for (lang, file, source) in [
        (
            "java",
            "Case.java",
            "class C { int calc(int x) { if (x > 0) return 1; else if (x < 0) return -1; else return 0; } }",
        ),
        (
            "javascript",
            "case.js",
            "function calc(x) { if (x > 0) return 1; else if (x < 0) return -1; else return 0; }",
        ),
        (
            "rust",
            "case.rs",
            "fn calc(x: i32) -> i32 { if x > 0 { 1 } else if x < 0 { -1 } else { 0 } }",
        ),
        (
            "python",
            "case.py",
            "def calc(x):\n    if x > 0:\n        return 1\n    elif x < 0:\n        return -1\n    else:\n        return 0\n",
        ),
    ] {
        let rows = native_rows(lang, file, source);
        assert_eq!(rows.len(), 1, "{lang}");
        assert_eq!(rows[0].metrics.cyclomatic, 3, "{lang}");
        assert_eq!(rows[0].metrics.cognitive, 3, "{lang}");
    }
}

#[test]
fn production_native_declarations_have_precise_ranges_and_parameters() {
    use std::{
        fs,
        sync::{Arc, atomic::AtomicBool},
    };
    use trellis::{
        capture::Capture, indexer::IndexOptions, model::CancelFlag, native_evidence::from_capture,
    };
    let root = tempfile::tempdir().unwrap();
    for (language, filename) in [
        ("java", "Example.java"),
        ("python", "example.py"),
        ("javascript", "example.js"),
        ("rust", "example.rs"),
    ] {
        fs::write(root.path().join(filename), fixture(language)).unwrap();
    }
    let identity =
        trellis::store::topology::WorkspaceIdentity::discover(Some(root.path()), root.path())
            .unwrap();
    let cancel: CancelFlag = Arc::new(AtomicBool::new(false));
    let capture = Capture::admit(&IndexOptions::new(root.path().into()), &cancel, &|_| {}).unwrap();
    let artifact = from_capture(&capture, root.path(), &identity.record_id, &cancel).unwrap();
    for (language, filename, loc, exits) in [
        ("java", "Example.java", 11, 3),
        ("python", "example.py", 11, 4),
        ("javascript", "example.js", 11, 3),
        ("rust", "example.rs", 7, 1),
    ] {
        let source = fixture(language);
        let declarations: Vec<_> = artifact
            .declarations
            .iter()
            .filter(|d| d.document.path == filename)
            .cloned()
            .collect();
        let calls: Vec<_> = artifact
            .calls
            .iter()
            .filter(|c| c.document.path == filename)
            .cloned()
            .collect();
        let regions: Vec<_> = artifact
            .control_regions
            .iter()
            .filter(|r| r.document.path == filename)
            .cloned()
            .collect();
        let rows = metrics::compute(
            language,
            source,
            &declarations,
            &calls,
            &regions,
            &mut || Ok(()),
        )
        .unwrap();
        assert_eq!(rows.len(), 1, "{language}");
        let row = &rows[0];
        assert!(row.sid.starts_with("sid:v1:"), "{language}");
        assert_eq!(
            row.range.start,
            source.find("calc").unwrap()
                - if language == "java" {
                    4
                } else if language == "rust" {
                    3
                } else if language == "javascript" {
                    9
                } else {
                    4
                },
            "{language}"
        );
        assert_eq!(row.metrics.parameters, 2, "{language}");
        assert_eq!(row.metrics.loc, loc, "{language}");
        assert_eq!(
            row.metrics.cyclomatic,
            if language == "rust" { 4 } else { 5 },
            "{language}"
        );
        assert_eq!(row.metrics.exits.returns, exits, "{language}");
        assert_eq!(
            row.metrics.max_nesting,
            // `try` and what it holds; the `case` and `catch` arms add no level (#987).
            if language == "rust" { 1 } else { 2 },
            "{language}"
        );
    }
}

#[test]
fn native_grammar_control_cases() {
    let cases = [
        (
            "java",
            "class C { int calc(int x) { switch (x) { case 1: return 1; default: return 0; } } }",
            2,
        ),
        (
            "python",
            "def calc(x):\n    try:\n        if x:\n            return 1 if x > 1 else 0\n    except ValueError:\n        return 2\n",
            4,
        ),
        (
            "javascript",
            "function calc(x) { switch (x) { case 1: return 1; default: return 0; } }",
            2,
        ),
        (
            "rust",
            "fn calc(x: i32) -> i32 { match x { 1 => 1, _ => 0 } }",
            2,
        ),
    ];
    for (lang, source, cyclomatic) in cases {
        let row = metrics::compute(
            lang,
            source,
            &[declaration(lang, source.len())],
            &[],
            &[],
            &mut || Ok(()),
        )
        .unwrap()
        .remove(0);
        assert_eq!(row.metrics.cyclomatic, cyclomatic, "{lang}");
    }
}

#[test]
fn represented_nested_callable_is_not_scored_in_parent() {
    use std::{
        fs,
        sync::{Arc, atomic::AtomicBool},
    };
    use trellis::{
        capture::Capture, indexer::IndexOptions, model::CancelFlag, native_evidence::from_capture,
    };
    let source = "def calc(x):\n    def inner(y):\n        if y:\n            return 1\n        return 0\n    return inner(x)\n";
    let root = tempfile::tempdir().unwrap();
    fs::write(root.path().join("example.py"), source).unwrap();
    let identity =
        trellis::store::topology::WorkspaceIdentity::discover(Some(root.path()), root.path())
            .unwrap();
    let cancel: CancelFlag = Arc::new(AtomicBool::new(false));
    let capture = Capture::admit(&IndexOptions::new(root.path().into()), &cancel, &|_| {}).unwrap();
    let artifact = from_capture(&capture, root.path(), &identity.record_id, &cancel).unwrap();
    let rows = metrics::compute(
        "python",
        source,
        &artifact.declarations,
        &artifact.calls,
        &artifact.control_regions,
        &mut || Ok(()),
    )
    .unwrap();
    assert_eq!(rows.len(), 2);
    let outer = rows.iter().find(|r| r.range.start == 0).unwrap();
    let inner = rows
        .iter()
        .find(|r| r.range.start == source.find("    def inner").unwrap() + 4)
        .unwrap();
    assert_eq!(outer.metrics.cyclomatic, 1);
    assert_eq!(inner.metrics.cyclomatic, 2);
    assert_eq!(outer.metrics.fan_out, 1);
    assert_eq!(inner.metrics.fan_out, 0);
    assert_eq!(outer.metrics.parameters, 1);
    assert_eq!(inner.metrics.parameters, 1);
    assert_eq!(outer.metrics.exits.returns, 1);
    assert_eq!(inner.metrics.exits.returns, 2);
}

#[test]
fn each_numeric_leaf_aggregates_from_declarations_without_recalculation() {
    let sources = [
        "def calc(x):\n    return x\n",
        "def calc(x):\n    if x:\n        return 1\n    return 0\n",
    ];
    let scores: Vec<_> = sources
        .iter()
        .map(|source| {
            metrics::compute(
                "python",
                source,
                &[declaration("python", source.len())],
                &[],
                &[],
                &mut || Ok(()),
            )
            .unwrap()
            .remove(0)
            .metrics
        })
        .collect();
    let selected = &["cyclomatic", "maintainabilityIndex", "halstead", "fanIn"];
    let sum = metrics::aggregate(&scores, "sum", selected).unwrap();
    let max = metrics::aggregate(&scores, "max", selected).unwrap();
    let mean = metrics::aggregate(&scores, "mean", selected).unwrap();
    assert_eq!(sum["cyclomatic"], 3);
    assert_eq!(max["cyclomatic"], 2);
    assert_eq!(mean["cyclomatic"], 1.5);
    assert_eq!(
        sum["halstead"]["N1"],
        scores
            .iter()
            .map(|s| s.halstead.total_operators)
            .sum::<usize>()
    );
    let volume_sum =
        (scores.iter().map(|s| s.halstead.volume).sum::<f64>() * 1_000_000.0).round() / 1_000_000.0;
    assert_eq!(sum["halstead"]["volume"], volume_sum);
    let mi_mean = (scores.iter().map(|s| s.maintainability_index).sum::<f64>() * 500_000.0).round()
        / 1_000_000.0;
    assert_eq!(mean["maintainabilityIndex"], mi_mean);
    assert!(mean["fanIn"]["value"].is_null());
}

#[test]
fn interpolated_literal_chunks_are_operands_without_delimiter_operators() {
    for (lang, source) in [
        ("javascript", "function calc(x) { return `a${x}b`; }"),
        (
            "python",
            r#"def calc(x):
    return f"a{x}b"
"#,
        ),
    ] {
        let score = metrics::compute(
            lang,
            source,
            &[declaration(lang, source.len())],
            &[],
            &[],
            &mut || Ok(()),
        )
        .unwrap()
        .remove(0)
        .metrics;
        assert_eq!((score.halstead.n1, score.halstead.n2), (1, 3), "{lang}");
        assert_eq!(
            (
                score.halstead.total_operators,
                score.halstead.total_operands
            ),
            (1, 3),
            "{lang}"
        );
    }
}

#[test]
fn resident_memo_limit_evicts_fifo_and_never_caches_oversized_score() {
    let src = fixture("rust");
    let declaration = declaration("rust", src.len());
    let mut tiny = MetricsMemo::new(1);
    for _ in 0..2 {
        metrics::compute_memoized(
            &mut tiny,
            SourceInput {
                language: "rust",
                path: "example",
                content_hash: "a",
                text: src,
            },
            std::slice::from_ref(&declaration),
            &[],
            &[],
            &mut || Ok(()),
        )
        .unwrap();
    }
    assert!(tiny.is_empty());
    let entry_bytes = 4 * std::mem::size_of::<metrics::Score>()
        + std::mem::size_of::<((String, String, String), Vec<metrics::Score>, usize)>()
        + std::mem::size_of::<Option<trellis::syntax_bounds::SyntaxGap>>()
        + metrics::VERSION.len()
        + "rust".len()
        + "a".len();
    let mut memo = MetricsMemo::new(entry_bytes + 8);
    for hash in ["a", "b"] {
        metrics::compute_memoized(
            &mut memo,
            SourceInput {
                language: "rust",
                path: "example",
                content_hash: hash,
                text: src,
            },
            std::slice::from_ref(&declaration),
            &[],
            &[],
            &mut || Ok(()),
        )
        .unwrap();
        assert_eq!(memo.len(), 1);
    }
}

#[test]
fn lambda_and_closure_nesting_increases_cognitive_but_not_cyclomatic() {
    let cases = [
        (
            "java",
            "class C { int calc() { java.util.function.Function<Integer,Integer> f = x -> x > 0 ? 1 : 0; return 0; } }",
            2,
        ),
        (
            "python",
            "def calc(x):\n    f = lambda y: 1 if y else 0\n    return f(x)\n",
            2,
        ),
        (
            "javascript",
            "function calc() { [1].map(x => x ? 1 : 0); }",
            2,
        ),
        (
            "rust",
            "fn calc() { let f = |x| if x { 1 } else { 0 }; }",
            3,
        ),
    ];
    for (lang, source, cognitive) in cases {
        let row = metrics::compute(
            lang,
            source,
            &[declaration(lang, source.len())],
            &[],
            &[],
            &mut || Ok(()),
        )
        .unwrap()
        .remove(0);
        assert_eq!(row.metrics.cyclomatic, 2, "{lang}");
        assert_eq!(row.metrics.cognitive, cognitive, "{lang}");
    }
}

#[test]
fn framework_arrow_callback_is_scored_separately_when_native_represents_it() {
    use std::{
        fs,
        sync::{Arc, atomic::AtomicBool},
    };
    use trellis::{
        capture::Capture, indexer::IndexOptions, model::CancelFlag, native_evidence::from_capture,
    };
    let source = "function calc(xs) { xs.map(x => { if (x) return x; return 0; }); return 0; }";
    let root = tempfile::tempdir().unwrap();
    fs::write(root.path().join("example.js"), source).unwrap();
    let identity =
        trellis::store::topology::WorkspaceIdentity::discover(Some(root.path()), root.path())
            .unwrap();
    let cancel: CancelFlag = Arc::new(AtomicBool::new(false));
    let capture = Capture::admit(&IndexOptions::new(root.path().into()), &cancel, &|_| {}).unwrap();
    let artifact = from_capture(&capture, root.path(), &identity.record_id, &cancel).unwrap();
    let rows = metrics::compute(
        "javascript",
        source,
        &artifact.declarations,
        &artifact.calls,
        &artifact.control_regions,
        &mut || Ok(()),
    )
    .unwrap();
    assert_eq!(rows.len(), 2);
    let parent = rows.iter().find(|r| r.range.start == 0).unwrap();
    let callback = rows.iter().find(|r| r.range.start != 0).unwrap();
    assert_eq!(parent.metrics.cyclomatic, 1);
    assert_eq!(parent.metrics.fan_out, 1);
    assert_eq!(callback.metrics.cyclomatic, 2);
    assert_eq!(callback.metrics.exits.returns, 2);
}

#[test]
fn deadline_from_parser_and_cancellation_during_score_walk_keep_memo_empty() {
    let src = "fn calc(x: i32) -> i32 { if x > 0 { x } else { 0 } }";
    let decl = declaration("rust", src.len());
    let mut memo = MetricsMemo::new(4096);
    let mut parse_checks = 0;
    let error = metrics::compute_memoized(
        &mut memo,
        SourceInput {
            language: "rust",
            path: "example",
            content_hash: "parse",
            text: src,
        },
        std::slice::from_ref(&decl),
        &[],
        &[],
        &mut || {
            parse_checks += 1;
            if parse_checks == 2 {
                anyhow::bail!("deadline_exceeded")
            }
            Ok(())
        },
    )
    .unwrap_err();
    assert_eq!(error.to_string(), "deadline_exceeded");
    assert!(parse_checks >= 2);
    assert!(memo.is_empty());
    let mut checks_without_scoring = 0;
    metrics::compute("rust", src, &[], &[], &[], &mut || {
        checks_without_scoring += 1;
        Ok(())
    })
    .unwrap();
    let mut score_checks = 0;
    let error = metrics::compute_memoized(
        &mut memo,
        SourceInput {
            language: "rust",
            path: "example",
            content_hash: "walk",
            text: src,
        },
        std::slice::from_ref(&decl),
        &[],
        &[],
        &mut || {
            score_checks += 1;
            if score_checks == checks_without_scoring + 2 {
                anyhow::bail!("cancelled")
            }
            Ok(())
        },
    )
    .unwrap_err();
    assert_eq!(error.to_string(), "cancelled");
    assert!(memo.is_empty());
}

#[test]
fn checked_serialization_rejects_cancellation_at_final_check() {
    let rows = vec!["value"; 10];
    let mut baseline = 0;
    metrics::serialize_checked(&rows, 4096, &mut || {
        baseline += 1;
        Ok(())
    })
    .unwrap();
    let mut checks = 0;
    let error = metrics::serialize_checked(&rows, 4096, &mut || {
        checks += 1;
        if checks == baseline {
            anyhow::bail!("cancelled")
        }
        Ok(())
    })
    .unwrap_err();
    assert_eq!(error.to_string(), "cancelled");
    assert_eq!(checks, baseline);
}

#[test]
fn java_javascript_rust_halstead_raw_and_derived_are_hand_checked() {
    let cases = [
        (
            "java",
            "class C { int calc(int x) { return x + 1; } }",
            "int calc",
            (2, 2, 2, 2),
        ),
        (
            "javascript",
            "function calc(x) { return x + 1; }",
            "function calc",
            (2, 2, 2, 2),
        ),
        ("rust", "fn calc() { return 1; }", "fn calc", (1, 1, 1, 1)),
    ];
    for (lang, source, begin, expected) in cases {
        let mut decl = declaration(lang, source.len());
        decl.range.start = source.find(begin).unwrap();
        if lang == "java" {
            decl.range.end = source.find("; }").unwrap() + 3;
        }
        let score = metrics::compute(lang, source, &[decl], &[], &[], &mut || Ok(()))
            .unwrap()
            .remove(0)
            .metrics;
        assert_eq!(
            (
                score.halstead.n1,
                score.halstead.n2,
                score.halstead.total_operators,
                score.halstead.total_operands
            ),
            expected,
            "{lang}"
        );
        assert_eq!(score.loc, 1, "{lang}");
        let expected_derived = match lang {
            "java" | "javascript" => (8.0, 1.0, 8.0, 0.002667, 93.542049),
            "rust" => (2.0, 0.5, 1.0, 0.000667, 97.757681),
            _ => unreachable!(),
        };
        assert_eq!(
            (
                score.halstead.volume,
                score.halstead.difficulty,
                score.halstead.effort,
                score.halstead.estimated_bugs,
                score.maintainability_index
            ),
            expected_derived,
            "{lang}"
        );
    }
}

#[test]
fn native_callable_headers_do_not_enter_halstead_but_retain_physical_lines() {
    for (lang, file, short, long) in [
        (
            "java",
            "Case.java",
            "class C { int calc() { return 1; } }",
            "class C { int calc(\n    int unused, String other\n) { return 1; } }",
        ),
        (
            "python",
            "case.py",
            "def calc():\n    return 1\n",
            "def calc(\n    unused, other\n):\n    return 1\n",
        ),
        (
            "javascript",
            "case.js",
            "function calc() { return 1; }",
            "function calc(\n    unused, other\n) { return 1; }",
        ),
        (
            "rust",
            "case.rs",
            "fn calc() { return 1; }",
            "fn calc(\n    unused: i32, other: i32\n) { return 1; }",
        ),
    ] {
        let original = native_rows(lang, file, short).remove(0).metrics;
        let changed = native_rows(lang, file, long).remove(0).metrics;
        assert_eq!(original.halstead, changed.halstead, "{lang}");
        assert_eq!(changed.loc, original.loc + 2, "{lang}");
        assert_eq!(changed.sloc, original.sloc + 2, "{lang}");
        assert_eq!(original.comment_lines, 0, "{lang}");
        assert_eq!(changed.comment_lines, 0, "{lang}");
    }
}

#[test]
fn bodyless_java_interface_method_has_no_halstead_tokens() {
    let source = "interface C { int calc(int x); }";
    let rows = native_rows("java", "Case.java", source);
    let row = rows
        .iter()
        .find(|r| r.range.start == source.find("int calc").unwrap())
        .unwrap();
    assert_eq!(row.metrics.halstead.length, 0);
    assert_eq!(row.metrics.sloc, 1);
    assert_eq!(row.metrics.loc, 1);
}

#[test]
fn java_annotation_is_excluded_from_halstead_without_dropping_method() {
    let plain = "class C { int calc() { return 1; } }";
    let decorated = "class C { @Deprecated int calc() { return 1; } }";
    let a = metrics::compute(
        "java",
        plain,
        &[declaration("java", plain.len())],
        &[],
        &[],
        &mut || Ok(()),
    )
    .unwrap()
    .remove(0)
    .metrics;
    let b = metrics::compute(
        "java",
        decorated,
        &[declaration("java", decorated.len())],
        &[],
        &[],
        &mut || Ok(()),
    )
    .unwrap()
    .remove(0)
    .metrics;
    assert_eq!(a.halstead, b.halstead);
    assert_eq!(a.sloc, b.sloc);
}

#[test]
fn labeled_break_adds_flat_cognitive_without_branch() {
    for (lang, source) in [
        (
            "java",
            "class C { void calc() { outer: while (true) { break outer; } } }",
        ),
        (
            "javascript",
            "function calc() { outer: while (true) { break outer; } }",
        ),
        (
            "typescript",
            "function calc(): void { outer: while (true) { break outer; } }",
        ),
        ("rust", "fn calc() { 'outer: loop { break 'outer; } }"),
    ] {
        let score = metrics::compute(
            lang,
            source,
            &[declaration(lang, source.len())],
            &[],
            &[],
            &mut || Ok(()),
        )
        .unwrap()
        .remove(0)
        .metrics;
        assert_eq!(score.cyclomatic, 2, "{lang}");
        assert_eq!(score.cognitive, 2, "{lang}");
    }
}

fn native_artifact(filename: &str, source: &str) -> trellis::native_evidence::Artifact {
    use std::{
        fs,
        sync::{Arc, atomic::AtomicBool},
    };
    use trellis::{
        capture::Capture, indexer::IndexOptions, model::CancelFlag, native_evidence::from_capture,
    };
    let root = tempfile::tempdir().unwrap();
    fs::write(root.path().join(filename), source).unwrap();
    let identity =
        trellis::store::topology::WorkspaceIdentity::discover(Some(root.path()), root.path())
            .unwrap();
    let cancel: CancelFlag = Arc::new(AtomicBool::new(false));
    let capture = Capture::admit(&IndexOptions::new(root.path().into()), &cancel, &|_| {}).unwrap();
    from_capture(&capture, root.path(), &identity.record_id, &cancel).unwrap()
}

fn native_rows(language: &str, filename: &str, source: &str) -> Vec<metrics::DeclarationMetrics> {
    let artifact = native_artifact(filename, source);
    metrics::compute(
        language,
        source,
        &artifact.declarations,
        &artifact.calls,
        &artifact.control_regions,
        &mut || Ok(()),
    )
    .unwrap()
}

#[test]
fn native_else_continuations_have_one_body_depth() {
    let python = "def calc(x):\n    if x:\n        return 1\n    else:\n        if x > 1:\n            return 2\n    return 0\n";
    let rust = "fn calc(x: i32) -> i32 { if x > 0 { 1 } else if x < 0 { -1 } else { 0 } }";
    for (lang, file, source) in [("python", "case.py", python), ("rust", "case.rs", rust)] {
        let rows = native_rows(lang, file, source);
        assert_eq!(rows.len(), 1, "{lang}");
        assert_eq!(rows[0].metrics.cyclomatic, 3, "{lang}");
        assert_eq!(
            rows[0].metrics.cognitive,
            if lang == "rust" { 3 } else { 4 },
            "{lang}"
        );
    }
}

#[test]
fn guarded_wildcards_are_nondefault_native_arms() {
    for (lang, file, guarded, plain) in [
        (
            "python",
            "case.py",
            "def calc(x):\n    match x:\n        case _ if x > 0:\n            return 1\n        case _:\n            return 0\n",
            "def calc(x):\n    match x:\n        case _:\n            return 0\n",
        ),
        (
            "rust",
            "case.rs",
            "fn calc(x: i32) -> i32 { match x { _ if x > 0 => 1, _ => 0 } }",
            "fn calc(x: i32) -> i32 { match x { _ => 0 } }",
        ),
    ] {
        assert_eq!(
            native_rows(lang, file, guarded)[0].metrics.cyclomatic,
            2,
            "{lang}"
        );
        assert_eq!(
            native_rows(lang, file, plain)[0].metrics.cyclomatic,
            1,
            "{lang}"
        );
    }
}

#[test]
fn native_qualified_comment_gap_is_not_self_recursion() {
    let qualified = "function calc(x) { obj./* gap */calc(x); }";
    let mixed = "function calc(x) { calc(x); obj./* gap */calc(x); }";
    let qualified_row = native_rows("javascript", "case.js", qualified).remove(0);
    let mixed_row = native_rows("javascript", "case.js", mixed).remove(0);
    assert_eq!(
        (
            qualified_row.metrics.cognitive,
            qualified_row.metrics.fan_out
        ),
        (0, 1)
    );
    assert_eq!(
        (mixed_row.metrics.cognitive, mixed_row.metrics.fan_out),
        (1, 2)
    );
}

#[test]
fn native_control_aliases_and_boolean_transitions_are_hand_checked() {
    for (lang, file, source, cc, cognitive) in [
        (
            "java",
            "Controls.java",
            include_str!("../fixtures/metrics/java/Controls.java"),
            7,
            7,
        ),
        (
            "python",
            "controls.py",
            include_str!("../fixtures/metrics/python/controls.py"),
            7,
            7,
        ),
        (
            "javascript",
            "controls.js",
            include_str!("../fixtures/metrics/javascript/controls.js"),
            6,
            6,
        ),
        (
            "rust",
            "controls.rs",
            include_str!("../fixtures/metrics/rust/controls.rs"),
            6,
            6,
        ),
    ] {
        let rows = native_rows(lang, file, source);
        assert_eq!(rows.len(), 1, "{lang}");
        assert_eq!(rows[0].metrics.cyclomatic, cc, "{lang}");
        assert_eq!(rows[0].metrics.cognitive, cognitive, "{lang}");
    }
}

#[test]
fn native_test_framework_callbacks_lambdas_and_recursion_are_distinct() {
    for (lang, file, source, named_start, test_marker, expected_cognitive) in [
        (
            "java",
            "CallbackTest.java",
            include_str!("../fixtures/metrics/java/CallbackTest.java"),
            "int calc",
            "@org.junit.jupiter.api.Test",
            2,
        ),
        (
            "python",
            "test_callback.py",
            include_str!("../fixtures/metrics/python/test_callback.py"),
            "def calc",
            "@pytest.mark.parametrize",
            2,
        ),
        (
            "javascript",
            "callback.test.js",
            include_str!("../fixtures/metrics/javascript/callback.test.js"),
            "function calc",
            r#"test("calc""#,
            2,
        ),
        (
            "rust",
            "callback.rs",
            include_str!("../fixtures/metrics/rust/callback.rs"),
            "fn calc",
            "#[test]",
            3,
        ),
    ] {
        assert!(source.contains(test_marker), "{lang}");
        let rows = native_rows(lang, file, source);
        assert!(rows.len() >= 3, "{lang}: {}", rows.len());
        let callback_start = source
            .find(match lang {
                "java" => "@org.junit.jupiter.api.Test",
                "python" => "def test_calc",
                "javascript" => "() =>",
                "rust" => "fn test_calc",
                _ => unreachable!(),
            })
            .unwrap();
        let callback = rows
            .iter()
            .find(|row| row.range.start == callback_start)
            .unwrap();
        assert_eq!(
            (callback.metrics.cyclomatic, callback.metrics.cognitive),
            (1, 0),
            "{lang}"
        );
        let lambda = rows
            .iter()
            .find(|row| {
                row.range.start > callback.range.start
                    && row.range.end <= callback.range.end
                    && row.metrics.cyclomatic == 2
            })
            .unwrap();
        assert_eq!(
            lambda.metrics.cognitive,
            if matches!(lang, "javascript" | "rust") {
                3
            } else {
                2
            },
            "{lang}"
        );

        let calc = rows
            .iter()
            .find(|row| row.range.start == source.find(named_start).unwrap())
            .unwrap();
        assert_eq!(calc.metrics.cyclomatic, 2, "{lang}");
        assert_eq!(calc.metrics.cognitive, expected_cognitive, "{lang}");
        assert_eq!(calc.metrics.fan_out, 1, "{lang}");
        assert!(
            rows.iter()
                .any(|row| row.sid != calc.sid && row.metrics.cyclomatic == 2),
            "{lang}: callback lambda"
        );
    }
}

#[test]
fn every_grammar_binds_the_current_declaration_role() {
    for language in ["java", "python", "javascript", "rust"] {
        let source = fixture(language);
        let mut memo = MetricsMemo::new(1024 * 1024);
        let mut native = declaration(language, source.trim_end().len());
        for role in [DeclarationRole::Production, DeclarationRole::Test] {
            native.role = role;
            let rows = metrics::compute_memoized(
                &mut memo,
                SourceInput {
                    language,
                    path: "example",
                    content_hash: "same",
                    text: source,
                },
                &[native.clone()],
                &[],
                &[],
                &mut || Ok(()),
            )
            .unwrap();
            assert_eq!(rows[0].role, role, "{language}");
            assert_eq!(memo.len(), 1, "{language}");
        }
    }
}

#[test]
fn warm_memo_rebinds_reordered_callables_by_source_range_and_current_role() {
    let plain = "fn plain() {}";
    let branch = "fn branch(x: bool) { if x { if x {} } }";
    let source = format!("{plain}\n{branch}\n");
    let mut declarations = Vec::new();
    for (name, start, end, role) in [
        ("plain", 0, plain.len(), DeclarationRole::Production),
        (
            "branch",
            plain.len() + 1,
            source.len() - 1,
            DeclarationRole::Test,
        ),
    ] {
        let mut native = declaration("rust", end);
        native.range.start = start;
        native.name = Some(name.into());
        native.syntax_id = format!("sid:v1:original-{name}");
        native.role = role;
        declarations.push(native);
    }
    let mut memo = MetricsMemo::new(1024 * 1024);
    let input = || SourceInput {
        language: "rust",
        path: "example",
        content_hash: "same-two-callables",
        text: &source,
    };
    let original =
        metrics::compute_memoized(&mut memo, input(), &declarations, &[], &[], &mut || Ok(()))
            .unwrap();
    assert_eq!(
        (
            original[0].metrics.cyclomatic,
            original[0].metrics.cognitive
        ),
        (1, 0)
    );
    assert_eq!(
        (
            original[1].metrics.cyclomatic,
            original[1].metrics.cognitive
        ),
        (3, 3)
    );
    let mut current = declarations.clone();
    current.reverse();
    for native in &mut current {
        std::sync::Arc::make_mut(&mut native.document).path = "tests/rebound.rs".into();
        native.syntax_id = format!("sid:v1:rebound-{}", native.name.as_deref().unwrap());
        native.role = match native.role {
            DeclarationRole::Production => DeclarationRole::Test,
            DeclarationRole::Test => DeclarationRole::Production,
        };
    }
    let uncached = metrics::compute("rust", &source, &current, &[], &[], &mut || Ok(())).unwrap();
    let rebound =
        metrics::compute_memoized(&mut memo, input(), &current, &[], &[], &mut || Ok(())).unwrap();
    assert_eq!(memo.len(), 1);
    for (name, expected_role, cyclomatic, cognitive) in [
        ("plain", DeclarationRole::Test, 1, 0),
        ("branch", DeclarationRole::Production, 3, 3),
    ] {
        let sid = format!("sid:v1:rebound-{name}");
        let fresh = uncached.iter().find(|row| row.sid == sid).unwrap();
        let warm = rebound
            .iter()
            .find(|row| row.sid == sid && row.range == fresh.range)
            .unwrap();
        assert_eq!(fresh.role, expected_role, "uncached {name}");
        assert_eq!(warm.role, expected_role, "memo hit {name}");
        assert_eq!(
            (fresh.metrics.cyclomatic, fresh.metrics.cognitive),
            (cyclomatic, cognitive),
            "uncached {name}"
        );
        assert_eq!(
            (warm.metrics.cyclomatic, warm.metrics.cognitive),
            (cyclomatic, cognitive),
            "memo hit {name}"
        );
        assert_eq!(
            warm, fresh,
            "current identity/range and score association for {name}"
        );
    }
}

#[test]
fn syntax_past_the_score_bounds_is_unmeasured_not_refused() {
    let text = format!(
        "def calc():\n    return {}1{}\n",
        "(".repeat(50_000),
        ")".repeat(50_000)
    );
    let rows = metrics::compute(
        "python",
        &text,
        &[declaration("python", text.trim_end().len())],
        &[],
        &[],
        &mut || Ok(()),
    )
    .unwrap();
    assert_eq!(rows.len(), 1);
}

#[test]
fn typescript_scores_follow_the_grammar_its_path_selects() {
    let src = "function calc(x: number, y: number) {\n  if (x && y) { return new Box<number>(<number>x); }\n  return y;\n}\n";
    let mut memo = MetricsMemo::new(1024 * 1024);
    let mut scored = |path: &'static str| {
        let mut native = declaration("typescript", src.trim_end().len());
        std::sync::Arc::make_mut(&mut native.document).path = path.into();
        metrics::compute_memoized(
            &mut memo,
            SourceInput {
                language: "typescript",
                path,
                content_hash: "identical-bytes",
                text: src,
            },
            &[native],
            &[],
            &[],
            &mut || Ok(()),
        )
        .unwrap()
    };
    let ts = scored("src/a.ts");
    let tsx = scored("src/a.tsx");
    assert_eq!(ts[0].metrics.cyclomatic, 3);
    assert_ne!(
        ts[0].metrics, tsx[0].metrics,
        "a `<T>x` cast parses only in .ts, so the two documents must not share scores"
    );
    assert_eq!(scored("src/b.ts")[0].metrics, ts[0].metrics);
}

#[test]
fn a_typescript_new_self_call_is_syntactic_recursion() {
    let recursive = native_rows(
        "typescript",
        "case.ts",
        "function Calc(): void { new Calc(); }\n",
    );
    let other = native_rows(
        "typescript",
        "case.ts",
        "function Calc(): void { new Other(); }\n",
    );
    assert_eq!(recursive[0].metrics.fan_out, 1);
    assert_eq!(
        recursive[0].metrics.cognitive,
        other[0].metrics.cognitive + 1
    );
}

fn native_max_nesting(language: &str, filename: &str, source: &str) -> usize {
    let rows = native_rows(language, filename, source);
    assert_eq!(rows.len(), 1, "{language}: {source}");
    rows[0].metrics.max_nesting
}

/// #987: a flat `else if` / `elif` chain is one level however long it is.
#[test]
fn a_flat_else_if_chain_is_one_nesting_level() {
    for (language, filename, source) in [
        (
            "javascript",
            "case.js",
            "function calc(x) { if (x === 1) { return 1; } else if (x === 2) { return 2; } else if (x === 3) { return 3; } else if (x === 4) { return 4; } else { return 0; } }",
        ),
        (
            "typescript",
            "case.ts",
            "function calc(x: number): number { if (x === 1) { return 1; } else if (x === 2) { return 2; } else if (x === 3) { return 3; } else { return 0; } }",
        ),
        (
            "rust",
            "case.rs",
            "fn calc(x: i32) -> i32 { if x == 1 { 1 } else if x == 2 { 2 } else if x == 3 { 3 } else if x == 4 { 4 } else { 0 } }",
        ),
        (
            "java",
            "Case.java",
            "class Case { int calc(int x) { if (x == 1) { return 1; } else if (x == 2) { return 2; } else if (x == 3) { return 3; } else if (x == 4) { return 4; } else { return 0; } } }",
        ),
        (
            "python",
            "case.py",
            "def calc(x):\n    if x == 1:\n        return 1\n    elif x == 2:\n        return 2\n    elif x == 3:\n        return 3\n    else:\n        return 0\n",
        ),
    ] {
        assert_eq!(
            native_max_nesting(language, filename, source),
            1,
            "{language}"
        );
    }
}

/// #987: a branch of a chain is as deep as the chain, so what it holds is one level deeper,
/// and an `if` inside an `else` block is not a continuation of the chain.
#[test]
fn blocks_inside_a_chain_or_an_else_block_still_nest() {
    for (language, filename, source, expected) in [
        (
            "javascript",
            "case.js",
            "function calc(x, y) { if (x) { return 1; } else if (y) { for (const v of y) { if (v) { return v; } } } return 0; }",
            3,
        ),
        (
            "javascript",
            "case.js",
            "function calc(x, y) { if (x) { return 1; } else { if (y) { return 2; } } return 0; }",
            2,
        ),
        (
            "javascript",
            "case.js",
            "function calc(x, y) { if (x) if (y) return 2; return 0; }",
            2,
        ),
        (
            "rust",
            "case.rs",
            "fn calc(x: i32, y: i32) -> i32 { if x > 0 { 1 } else { if y > 0 { 2 } else { 0 } } }",
            2,
        ),
        (
            "java",
            "Case.java",
            "class Case { int calc(int x, int y) { if (x > 0) if (y > 0) return 2; return 0; } }",
            2,
        ),
        (
            "java",
            "Case.java",
            "class Case { int calc(int x, int y) { if (x > 0) { return 1; } else { if (y > 0) { return 2; } } return 0; } }",
            2,
        ),
        (
            "python",
            "case.py",
            "def calc(x, y):\n    if x:\n        return 1\n    else:\n        if y:\n            return 2\n    return 0\n",
            2,
        ),
    ] {
        assert_eq!(
            native_max_nesting(language, filename, source),
            expected,
            "{language}: {source}"
        );
    }
}

/// #987: a `case`, `catch` or `finally` is an arm of its statement, not a level inside it.
#[test]
fn switch_and_try_arms_are_as_deep_as_their_statement() {
    for (language, filename, source, expected) in [
        (
            "javascript",
            "case.js",
            "function calc(x) { switch (x) { case 1: return 1; default: return 0; } }",
            1,
        ),
        (
            "javascript",
            "case.js",
            "function calc(x, y) { switch (x) { case 1: if (y) { return 1; } break; default: return 0; } return 2; }",
            2,
        ),
        (
            "javascript",
            "case.js",
            "function calc(x) { try { return x(); } catch (e) { return 1; } finally { x = null; } }",
            1,
        ),
        (
            "java",
            "Case.java",
            "class Case { int calc(int x) { try { return x; } catch (RuntimeException e) { if (x > 0) { return 1; } return 0; } } }",
            2,
        ),
    ] {
        assert_eq!(
            native_max_nesting(language, filename, source),
            expected,
            "{language}: {source}"
        );
    }
}

/// #1120: Java's `try (resource)` is a stored level like a plain `try`, so what its body
/// holds is one level deeper and its `catch` and `finally` are level with it.
#[test]
fn a_try_with_resources_is_a_level_and_its_arms_are_level_with_it() {
    for (source, expected) in [
        (
            "class Case { int calc(java.io.Reader in) { try (java.io.Reader r = in) { return r.read(); } catch (java.io.IOException e) { return -1; } } }",
            1,
        ),
        (
            "class Case { int calc(java.io.Reader in, int x) { try (java.io.Reader r = in) { if (x > 0) { return x; } return r.read(); } } }",
            2,
        ),
        (
            "class Case { int calc(java.io.Reader in, int x) { try (java.io.Reader r = in) { return r.read(); } catch (java.io.IOException e) { if (x > 0) { return x; } return -1; } } }",
            2,
        ),
        (
            "class Case { int calc(java.io.Reader in) { try (java.io.Reader r = in) { return r.read(); } catch (java.io.IOException e) { return -1; } catch (RuntimeException e) { return -2; } finally { in = null; } } }",
            1,
        ),
        // Inside a stored `try`, the resource statement is one level deeper, its own `catch`
        // is level with it, and the outer `catch` is level with the outer `try`.
        (
            "class Case { int calc(java.io.Reader in) { try { try (java.io.Reader r = in) { return r.read(); } catch (java.io.IOException e) { return -1; } } catch (RuntimeException e) { return -2; } } }",
            2,
        ),
        (
            "class Case { int calc(java.io.Reader in, int x) { try { try (java.io.Reader r = in) { if (x > 0) { return x; } return r.read(); } } catch (RuntimeException e) { return -2; } } }",
            3,
        ),
    ] {
        assert_eq!(
            native_max_nesting("java", "Case.java", source),
            expected,
            "{source}"
        );
    }
}

/// #987 review: every arm of a stored statement is level with it, whatever sits between two
/// arms, and so are Python's `else` and `finally` after a loop or a `try`.
#[test]
fn every_arm_of_a_stored_statement_is_level_with_it() {
    for (language, filename, source) in [
        (
            "java",
            "Case.java",
            "class Case { int calc(int x) { try { return x; } catch (IllegalStateException e) { return 1; } // next\n catch (RuntimeException e) { return 2; } finally { x = 0; } } }",
        ),
        (
            "python",
            "case.py",
            "def calc(x):\n    try:\n        return x()\n    except ValueError:\n        return 1\n    else:\n        return 2\n    finally:\n        x = None\n",
        ),
        (
            "python",
            "case.py",
            "def calc(xs):\n    for x in xs:\n        return x\n    else:\n        return 0\n",
        ),
    ] {
        assert_eq!(
            native_max_nesting(language, filename, source),
            1,
            "{language}: {source}"
        );
    }
}

/// #1120: Rust's `while` (also `while let`) and Java's enhanced `for` are stored loops, so
/// what they hold is one level deeper, as under any other loop.
#[test]
fn every_loop_form_is_a_nesting_level() {
    for (language, filename, source) in [
        (
            "rust",
            "case.rs",
            "fn calc(xs: &[u32]) { let mut i = 0; while i < xs.len() { if xs[i] > 0 { } i += 1; } }",
        ),
        (
            "rust",
            "case.rs",
            "fn calc(mut o: Option<u32>) { while let Some(v) = o { if v > 0 { } o = None; } }",
        ),
        (
            "java",
            "Case.java",
            "class Case { void calc(int[] xs) { for (int v : xs) { if (v > 0) { } } } }",
        ),
    ] {
        assert_eq!(
            native_max_nesting(language, filename, source),
            2,
            "{language}: {source}"
        );
    }
}

/// #1120: Python's `except` is a stored handler and, like `catch`, an arm of its `try`: what
/// it holds is one level below the `try`, not two.
#[test]
fn a_python_except_is_level_with_its_try() {
    for (source, expected) in [
        (
            "def calc(x):\n    try:\n        return x()\n    except ValueError:\n        return 1\n",
            1,
        ),
        (
            "def calc(x, y):\n    try:\n        return x()\n    except ValueError:\n        if y:\n            return 1\n        return 0\n",
            2,
        ),
        (
            "def calc(x, y):\n    try:\n        return x()\n    except* ValueError:\n        if y:\n            return 1\n        return 0\n",
            2,
        ),
    ] {
        assert_eq!(
            native_max_nesting("python", "case.py", source),
            expected,
            "{source}"
        );
    }
}

/// The kinds of the control regions native extraction stores for one document, in stored
/// order.
fn native_region_kinds(filename: &str, source: &str) -> Vec<String> {
    native_artifact(filename, source)
        .control_regions
        .into_iter()
        .map(|region| region.kind)
        .collect()
}

/// One language's audit table (#1120): each body, wrapped in a callable, stores exactly the
/// listed region kinds. Every branch, loop, switch or match, `try` and handler is a region,
/// and so are the `else`, `elif`, `case`, `default` and `finally` arms where the grammar has
/// them as nodes; a statement that neither branches nor loops is not. Every differing row is
/// reported, not only the first.
fn assert_region_table(filename: &str, wrap: impl Fn(&str) -> String, rows: &[(&str, &[&str])]) {
    let failures: Vec<String> = rows
        .iter()
        .filter_map(|(body, expected)| {
            let kinds = native_region_kinds(filename, &wrap(body));
            (kinds[..] != expected[..])
                .then(|| format!("{body:?}: stored {kinds:?}, expected {expected:?}"))
        })
        .collect();
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn rust_control_regions_cover_every_branch_and_loop() {
    assert_region_table(
        "case.rs",
        |body| format!("fn calc(x: i32, xs: &[i32], o: Option<i32>) {{ {body} }}"),
        &[
            ("if x > 0 { }", &["if_expression"]),
            ("if x > 0 { } else { }", &["if_expression", "else_clause"]),
            (
                "if let Some(v) = o { } else if x > 0 { }",
                &["if_expression", "else_clause", "if_expression"],
            ),
            ("while x > 0 { }", &["while_expression"]),
            ("while let Some(v) = o { }", &["while_expression"]),
            ("loop { break; }", &["loop_expression"]),
            ("for v in xs { }", &["for_expression"]),
            ("match x { 0 => {} _ => {} }", &["match_expression"]),
        ],
    );
}

#[test]
fn java_control_regions_cover_every_branch_loop_and_handler() {
    assert_region_table(
        "Case.java",
        |body| {
            format!(
                "class Case {{ void calc(int x, int[] xs, java.io.Reader in) throws Exception {{ {body} }} }}"
            )
        },
        &[
            ("if (x > 0) { }", &["if_statement"]),
            // Java's `else` is a field of its `if`, not a clause of its own.
            ("if (x > 0) { } else { }", &["if_statement"]),
            (
                "if (x > 0) { } else if (x < 0) { }",
                &["if_statement", "if_statement"],
            ),
            ("while (x > 0) { x--; }", &["while_statement"]),
            ("do { x--; } while (x > 0);", &["do_statement"]),
            ("for (int i = 0; i < x; i++) { }", &["for_statement"]),
            ("for (int v : xs) { }", &["enhanced_for_statement"]),
            (
                "switch (x) { case 1: break; default: break; }",
                &["switch_expression"],
            ),
            (
                "int y = switch (x) { case 1 -> 2; default -> 3; };",
                &["switch_expression"],
            ),
            (
                "try { x++; } catch (RuntimeException e) { } finally { x = 0; }",
                &["try_statement", "catch_clause", "finally_clause"],
            ),
            (
                "try (java.io.Reader r = in) { r.read(); } catch (java.io.IOException e) { } finally { x = 0; }",
                &[
                    "try_with_resources_statement",
                    "catch_clause",
                    "finally_clause",
                ],
            ),
            ("int y = x > 0 ? 1 : 2;", &["ternary_expression"]),
            // A lock neither branches nor loops.
            ("synchronized (this) { x++; }", &[]),
        ],
    );
}

#[test]
fn python_control_regions_cover_every_branch_loop_and_handler() {
    assert_region_table(
        "case.py",
        |body| {
            let body: Vec<String> = body.lines().map(|line| format!("    {line}")).collect();
            format!("def calc(x, xs):\n{}\n", body.join("\n"))
        },
        &[
            ("if x:\n    pass", &["if_statement"]),
            (
                "if x:\n    pass\nelif xs:\n    pass\nelse:\n    pass",
                &["if_statement", "elif_clause", "else_clause"],
            ),
            (
                "for v in xs:\n    pass\nelse:\n    pass",
                &["for_statement", "else_clause"],
            ),
            (
                "while x:\n    x -= 1\nelse:\n    pass",
                &["while_statement", "else_clause"],
            ),
            (
                "try:\n    x()\nexcept ValueError:\n    pass\nexcept (KeyError, TypeError) as e:\n    pass\nelse:\n    pass\nfinally:\n    pass",
                &[
                    "try_statement",
                    "except_clause",
                    "except_clause",
                    "else_clause",
                    "finally_clause",
                ],
            ),
            (
                "try:\n    x()\nexcept* ValueError:\n    pass",
                &["try_statement", "except_clause"],
            ),
            (
                "match x:\n    case 1:\n        pass\n    case _:\n        pass",
                &["match_statement"],
            ),
            ("y = 1 if x else 2", &["conditional_expression"]),
            // A context manager neither branches nor loops.
            ("with x:\n    pass", &[]),
        ],
    );
}

/// The JavaScript and TypeScript grammars share these statements; the audit found none
/// missing, so these tables pin the existing set.
const JS_REGION_ROWS: &[(&str, &[&str])] = &[
    ("if (x) { } else { }", &["if_statement", "else_clause"]),
    (
        "if (x) { } else if (xs) { }",
        &["if_statement", "else_clause", "if_statement"],
    ),
    ("for (let i = 0; i < x; i++) { }", &["for_statement"]),
    ("for (const k in xs) { }", &["for_in_statement"]),
    ("for (const v of xs) { }", &["for_in_statement"]),
    ("while (x) { x--; }", &["while_statement"]),
    ("do { x--; } while (x);", &["do_statement"]),
    (
        "switch (x) { case 1: break; default: break; }",
        &["switch_statement", "switch_case", "switch_default"],
    ),
    (
        "try { x(); } catch (e) { } finally { x = 0; }",
        &["try_statement", "catch_clause", "finally_clause"],
    ),
    ("const y = x ? 1 : 2;", &["ternary_expression"]),
];

#[test]
fn javascript_control_regions_cover_every_branch_loop_and_handler() {
    let mut rows = JS_REGION_ROWS.to_vec();
    // `with` only changes scope.
    rows.push(("with (xs) { x(); }", &[]));
    assert_region_table(
        "case.js",
        |body| format!("function calc(x, xs) {{ {body} }}"),
        &rows,
    );
}

#[test]
fn typescript_control_regions_cover_every_branch_loop_and_handler() {
    assert_region_table(
        "case.ts",
        |body| format!("function calc(x: any, xs: any): void {{ {body} }}"),
        JS_REGION_ROWS,
    );
}
