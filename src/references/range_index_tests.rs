use super::*;
use crate::native_evidence::Range;

#[test]
fn indexed_enclosure_matches_linear_ranges_and_stored_order() {
    let ranges = [
        Range { start: 0, end: 100 },
        Range { start: 20, end: 40 },
        Range { start: 5, end: 30 },
        Range { start: 20, end: 40 },
        Range { start: 40, end: 40 },
        Range { start: 60, end: 80 },
    ];
    let mut work = Work::new(5_000_000);
    let index = RangeIndex::new(ranges.iter(), &mut work, &mut || Ok(())).unwrap();
    for start in 0..=101 {
        for end in start..=101 {
            let expected: Vec<_> = ranges
                .iter()
                .enumerate()
                .filter(|(_, r)| r.start <= start && r.end >= end)
                .map(|(i, _)| i)
                .collect();
            let mut found = index
                .enclosing(start, end, &mut work, &mut || Ok(()))
                .unwrap();
            // Call enclosure chooses the first stored call, not the narrowest.
            assert_eq!(found.iter().min(), expected.first());
            found.sort_unstable();
            assert_eq!(found, expected, "{start}..{end}");
        }
    }
}

#[test]
fn range_index_work_is_bounded_and_cancellable() {
    let ranges = [Range { start: 0, end: 100 }];
    let mut work = Work::new(5_000_000);
    let index = RangeIndex::new(ranges.iter(), &mut work, &mut || Ok(())).unwrap();
    work.used = work.limit;
    let error = index
        .enclosing(5, 10, &mut work, &mut || Ok(()))
        .unwrap_err();
    assert_eq!(error.to_string(), "bounded_work: reference owner lookup");
    let mut checks = 0;
    let error = RangeIndex::new(ranges.iter(), &mut Work::new(5_000_000), &mut || {
        checks += 1;
        ensure!(checks < 3, "cancelled");
        Ok(())
    })
    .err()
    .unwrap();
    assert_eq!(error.to_string(), "cancelled");
    let error = index
        .enclosing(5, 10, &mut Work::new(5_000_000), &mut || {
            anyhow::bail!("cancelled")
        })
        .unwrap_err();
    assert_eq!(error.to_string(), "cancelled");
}

/// #1703: a `#[path]` import is attributed to its `mod` item, through the one owner lookup
/// that also gives the site its public owner, while its published range is the attribute's.
#[test]
fn a_path_import_is_attributed_to_its_mod_item_with_one_owner_lookup() {
    let attribute = r#"#[path = "other/helpers.rs"]"#;
    let source = format!("{attribute}\nmod helpers;\npub fn f() {{}}\n");
    let snapshot = super::parallel_tests::snapshot_of(&[
        ("src/lib.rs", &source),
        ("src/other/helpers.rs", "pub fn helper() {}\n"),
    ]);
    let doc = snapshot
        .documents
        .iter()
        .find(|doc| doc.key.path == "src/lib.rs")
        .unwrap();
    let tree = parse(doc, &mut || Ok(())).unwrap();
    let prepared = prepare_file(0, doc, &tree, 5_000_000, &mut || Ok(())).unwrap();
    let site = prepared
        .sites
        .iter()
        .find(|site| {
            site.raw
                .as_ref()
                .is_some_and(|raw| raw.attributed.is_some())
        })
        .expect("the #[path] import site");
    let (start, end) = site.raw.as_ref().unwrap().attributed.unwrap();
    assert_eq!(&source[start..end], "mod helpers;");
    assert_eq!(
        (site.site.range.start, site.site.range.end),
        (0, attribute.len())
    );
    let module = doc
        .declarations
        .iter()
        .position(|d| d.range.start == start && d.range.end == end)
        .expect("the mod declaration");
    assert_eq!(site.site.owner_index, Some(u32::try_from(module).unwrap()));
    // Grouping is charged for the one lookup, of the `mod` item's range, that found the owner.
    let mut work = Work::new(usize::MAX);
    let index = RangeIndex::new(
        doc.declarations.iter().map(|d| &d.range),
        &mut work,
        &mut || Ok(()),
    )
    .unwrap();
    let before = work.used;
    index
        .enclosing(start, end, &mut work, &mut || Ok(()))
        .unwrap();
    assert_eq!(
        serde_json::to_value(site.site.attribution).unwrap(),
        serde_json::json!({"owner": module, "lookup_work": work.used - before})
    );
}
