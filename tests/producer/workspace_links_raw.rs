//! Workspace links v2 driver admission and raw-output tests (#1978).
//! No imported-target or product-run retry claims are made by this harness.

use crate::real::{self, Availability};
use serde_json::Value;
use std::{fs, path::PathBuf, process::Command};

fn repo() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn run(selection: &str, availability: Availability) -> Option<Value> {
    let environment = real::real_producer_env();
    let path = environment
        .iter()
        .find(|(name, _)| name == "PATH")
        .map(|(_, value)| value)
        .expect("declared PATH");
    let dirs: Vec<_> = std::env::split_paths(path).collect();
    let launcher = dirs
        .iter()
        .map(|dir| dir.join("scip-typescript"))
        .find(|candidate| match fs::symlink_metadata(candidate) {
            Ok(_) => true,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
            Err(error) => panic!("inspect {}: {error}", candidate.display()),
        });
    let Some(launcher) = launcher else {
        assert_eq!(
            availability,
            Availability::SkipIfUnavailable,
            "producer_unavailable: no scip-typescript on the declared PATH"
        );
        println!("SKIP producer_unavailable: scip-typescript: no package on the declared PATH");
        return None;
    };
    let launcher = fs::canonicalize(launcher).expect("resolve installed scip-typescript launcher");
    let package = launcher
        .ancestors()
        .skip(1)
        .take(4)
        .find(|dir| dir.join("dist/src/main.js").is_file() && dir.join("package.json").is_file())
        .expect("installed scip-typescript package");
    let manifest: Value =
        serde_json::from_slice(&fs::read(package.join("package.json")).unwrap()).unwrap();
    assert_eq!(manifest["name"], "@sourcegraph/scip-typescript");
    assert_eq!(manifest["version"], "0.4.0", "wrong installed producer");
    assert_eq!(launcher, package.join("dist/src/main.js"));
    let node = dirs
        .iter()
        .map(|dir| dir.join("node"))
        .find(|candidate| candidate.is_file())
        .map(|node| fs::canonicalize(node).expect("resolve installed Node"))
        .expect("Node is required beside an installed producer");
    let scratch = tempfile::tempdir().unwrap();
    let home = scratch.path().join("home");
    fs::create_dir(&home).unwrap();
    let result_file = scratch.path().join("result.json");
    let mut command = Command::new(node);
    command
        .arg(repo().join("tests/producer/workspace_links_raw.cjs"))
        .arg(selection)
        .arg(&launcher)
        .arg(repo().join("src/producer/drivers/scip-typescript-packages.cjs"))
        .arg(repo().join("tests/fixtures/producer/workspace-links/raw"))
        .arg(scratch.path())
        .arg(&result_file)
        .current_dir(repo())
        .envs(environment)
        .env("HOME", &home);
    for name in [
        "TRELLIS_SEARCH_MODEL",
        "TRELLIS_SEARCH_BACKEND",
        "TRELLIS_INDEX_DIAGNOSTICS",
    ] {
        command.env_remove(name);
    }
    let output = command
        .output()
        .expect("execute raw workspace-links harness");
    println!("{}", String::from_utf8_lossy(&output.stdout));
    assert!(
        output.status.success(),
        "raw harness failed ({:?}):\n{}\n{}",
        output.status.code(),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    );
    let result: Value = serde_json::from_slice(&fs::read(result_file).unwrap()).unwrap();
    assert_eq!(result["producer"], "0.4.0");
    assert_eq!(result["typescript"], "5.9.3");
    assert_eq!(result["failed"], 0, "{result}");
    assert_eq!(result["skipped"], 0, "{result}");
    let inventory = match selection {
        "ported_guard_cases" => Some(("G", 51)),
        "ported_combined_cases" => Some(("B", 35)),
        _ => None,
    };
    if let Some((prefix, count)) = inventory {
        let ids: Vec<_> = (1..=count).map(|id| format!("{prefix}{id:02}")).collect();
        assert_eq!(result["executed"], count, "{result}");
        assert_eq!(result["ids"], serde_json::json!(ids), "{result}");
    } else if selection.len() == 3 && (selection.starts_with('G') || selection.starts_with('B')) {
        assert_eq!(result["executed"], 1, "{result}");
        assert_eq!(result["ids"], serde_json::json!([selection]), "{result}");
    } else {
        assert!(
            result["executed"].as_u64().unwrap() > 0,
            "no selected assertions executed"
        );
    }
    Some(result)
}

macro_rules! raw_cases {
    ($module:ident { $($name:ident: $id:literal),+ $(,)? }) => {
        mod $module {
            $(
                #[test]
                fn $name() {
                    super::run($id, super::Availability::SkipIfUnavailable);
                }
            )+
        }
    };
}

raw_cases!(ported_guard_cases {
    g01_main_node10: "G01",
    g02_unrelated_peer: "G02",
    g03_deep_bundler_importer: "G03",
    g04_exports_subpath: "G04",
    g05_exports_pattern: "G05",
    g06_types_versions_subpath: "G06",
    g07_custom_source_condition: "G07",
    g08_nodenext_require_condition: "G08",
    g09_uncaptured_types_before_main: "G09",
    g10_uncaptured_types_before_index: "G10",
    g11_uncaptured_types_export: "G11",
    g12_ignored_types_export: "G12",
    g13_typescript_finds_no_file: "G13",
    g14_subpath_manifest_ignored_output: "G14",
    g15_subpath_manifest_not_captured: "G15",
    g16_exports_before_nested_manifest: "G16",
    g17_direct_subpath: "G17",
    g18_directory_subpath: "G18",
    g19_symlink_directory_hint: "G19",
    g20_symlink_file_hint: "G20",
    g21_base_url_outside_modules: "G21",
    g22_missing_first_paths_folder: "G22",
    g23_ignored_first_paths_folder: "G23",
    g24_paths_into_other_package: "G24",
    g25_paths_into_virtual_member: "G25",
    g26_captured_paths_mapping_wins: "G26",
    g27_preserve_symlinks: "G27",
    g28_main_leaves_member: "G28",
    g29_preauthorized_root_importer: "G29",
    g30_preauthorized_root_fallback: "G30",
    g31_imports_other_member_first: "G31",
    g32_imports_external_first: "G32",
    g33_imports_linked_member_first: "G33",
    g34_internal_imports_ordinary_fallback: "G34",
    g35_self_import_root_fallback: "G35",
    g36_no_single_or_fallback: "G36",
    g37_mentioned_nonqualifying_range: "G37",
    g38_dependency_free_manifest: "G38",
    g39_empty_dependency_field: "G39",
    g40_nested_lock_boundary: "G40",
    g41_javascript_entry: "G41",
    g42_javascript_without_single: "G42",
    g43_ignored_sibling_declaration: "G43",
    g44_dotted_prospective_folder: "G44",
    g45_index_web_tsx: "G45",
    g46_ignored_dotted_folder: "G46",
    g47_scoped_trailing_slash: "G47",
    g48_bundler_trailing_slash: "G48",
    g49_root_preset_and_js: "G49",
    g50_preset_and_conflicting_name: "G50",
    g51_deep_preset_and_js: "G51",
});

raw_cases!(ported_combined_cases {
    b01_link_between_packages: "B01",
    b02_no_links: "B02",
    b03_unused_table_bytes: "B03",
    b04_authored_links: "B04",
    b05_authored_reservations: "B05",
    b06_target_config_failure: "B06",
    b07_duplicate_captured_identity: "B07",
    b08_forced_duplicate_package_retry: "B08",
    b09_authored_reexport_twin: "B09",
    b10_reexport_without_twin: "B10",
    b11_unemitted_twin: "B11",
    b12_both_exact_definitions: "B12",
    b13_read_but_unnamed_twin: "B13",
    b14_generic_relative_declaration: "B14",
    b15_rejection_before_preset_overlay: "B15",
    b16_twin_calls_reexport: "B16",
    b17_real_document_different_identity: "B17",
    b18_real_document_before_emission_stop: "B18",
    b19_constructor_twin: "B19",
    b20_unrelated_full_symbol: "B20",
    b21_meta_keep_property: "B21",
    b22_meta_object_method: "B22",
    b23_meta_twin_calls_link: "B23",
    b24_meta_without_twin: "B24",
    b25_discarded_library_reads: "B25",
    b26_library_no_links_control: "B26",
    b27_kept_library_read_blocks_later_package: "B27",
    b28_without_library_read_later_package_runs: "B28",
    b29_retained_probe_overflow: "B29",
    b30_probes_within_limit: "B30",
    b31_preset_paths_into_modules: "B31",
    b32_forwarded_preset_paths_into_modules: "B32",
    b33_preset_paths_back_into_source: "B33",
    b34_root_preset_and_js_subpath: "B34",
    b35_project_specific_resolution_modes: "B35",
});

#[test]
#[ignore = "strict real-producer evidence: requires scip-typescript 0.4.0 and TypeScript 5.9.3"]
fn strict_pinned_producer() {
    assert!(run("ported_guard_cases", Availability::Required).is_some());
    assert!(run("ported_combined_cases", Availability::Required).is_some());
    assert!(
        run(
            "scoped_root_fallback_covered_and_uncovered",
            Availability::Required
        )
        .is_some()
    );
    assert!(
        run(
            "generated_project_scopes_ambient_modules",
            Availability::Required
        )
        .is_some()
    );
}

macro_rules! protocol_tests {
    ($($name:ident),+ $(,)?) => {
        $(
            #[test]
            fn $name() {
                run(stringify!($name), Availability::SkipIfUnavailable);
            }
        )+
    };
}

protocol_tests!(
    v2_bad_table_fails_before_output,
    v2_report_protocol_and_retained_counts,
    v2_complete_identity_and_limit_reports,
    resolution_mode_counting,
    fatal_or_bad_table_never_retries,
    driver_version_guard_refuses_links,
    authored_shared_name_identity_matrix,
    package_identity_retry_discards_attempt,
    nested_boundaries_block_links,
    nonmember_tsconfig_does_not_invalidate_table,
    effective_project_options_and_import_text,
    manifest_paths_that_can_leave_the_member_refuse_links,
    ignore_lines_match_without_backtracking,
    link_counts_only_if_every_install_place_gives_one_file,
    options_that_can_reach_the_link_by_path_refuse_it,
    deeply_nested_manifest_refuses_link,
    importer_outside_checkout_is_counted_without_its_folder,
    other_name_node_modules_miss_refuses_link,
    linked_member_ambient_declaration_applies,
    generated_project_scopes_ambient_modules,
    discarded_link_attempt_overflow_does_not_reject_run,
    root_fallback_denied_admission,
    scoped_root_fallback_covered_and_uncovered,
    root_fallback_denial_entry_cap,
    real_paths_are_looked_up_once,
);
