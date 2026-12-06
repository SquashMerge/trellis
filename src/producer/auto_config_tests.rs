use super::auto_config::{self, AutoConfig, ConfigState};
use std::{collections::BTreeMap, fs, os::unix::fs::symlink, path::Path, time::Duration};

fn known(name: &str) -> bool {
    matches!(name, "rust-analyzer" | "pyrefly")
}

/// Only `pyrefly` has a resident row in these tests.
fn resident_row(name: &str) -> bool {
    name == "pyrefly"
}

/// No resident row emits deltas in these tests, unless a test says so.
fn no_delta(_: &str) -> bool {
    false
}

fn write(root: &Path, text: &str) {
    fs::create_dir_all(root.join(".trellis")).unwrap();
    fs::write(root.join(".trellis/producers.toml"), text).unwrap();
}

fn load_text(text: &str) -> ConfigState {
    let temp = tempfile::tempdir().unwrap();
    write(temp.path(), text);
    auto_config::load(temp.path(), known, resident_row, no_delta)
}

fn invalid(text: &str) -> &'static str {
    match load_text(text) {
        ConfigState::Invalid(reason) => reason,
        other => panic!("expected invalid, got {other:?}"),
    }
}

#[test]
fn defaults_apply_to_an_empty_table() {
    let ConfigState::Valid(tables) = load_text("[auto.rust-analyzer]\n") else {
        panic!("valid");
    };
    let config = tables["rust-analyzer"];
    assert_eq!(config, AutoConfig::default());
    assert!(!config.enabled);
    assert_eq!(config.quiet, Duration::from_secs(60));
    assert_eq!(config.min_interval, Duration::from_secs(120));
    assert!(config.battery_gate && config.load_gate);
}

#[test]
fn gate_switches_are_read_independently() {
    let ConfigState::Valid(tables) = load_text(
        "[auto.rust-analyzer]\nbatteryGate = false\n\
         [auto.pyrefly]\nloadGate = false\n",
    ) else {
        panic!("valid");
    };
    assert!(!tables["rust-analyzer"].battery_gate);
    assert!(tables["rust-analyzer"].load_gate);
    assert!(tables["pyrefly"].battery_gate);
    assert!(!tables["pyrefly"].load_gate);
}

#[test]
fn a_non_boolean_gate_switch_is_a_schema_error() {
    for text in [
        "[auto.rust-analyzer]\nbatteryGate = \"off\"\n",
        "[auto.rust-analyzer]\nloadGate = 0\n",
    ] {
        assert_eq!(invalid(text), auto_config::SCHEMA, "{text}");
    }
}

#[test]
fn explicit_values_are_read() {
    let ConfigState::Valid(tables) = load_text(
        "[auto.rust-analyzer]\nenabled = true\nquietSecs = 3600\nminIntervalSecs = 86400\n\
         [auto.pyrefly]\nenabled = false\nquietSecs = 1\nminIntervalSecs = 60\n",
    ) else {
        panic!("valid");
    };
    assert_eq!(
        tables["rust-analyzer"],
        AutoConfig {
            enabled: true,
            quiet: Duration::from_secs(3600),
            min_interval: Duration::from_secs(86_400),
            battery_gate: true,
            load_gate: true,
            resident: false,
            resident_idle: Duration::from_secs(600),
        }
    );
    assert_eq!(tables["pyrefly"].quiet, Duration::from_secs(1));
    assert_eq!(tables["pyrefly"].min_interval, Duration::from_secs(60));
}

#[test]
fn an_explicit_min_interval_overrides_the_default() {
    // 600 was the default before #1421; written out, it is still honoured.
    let ConfigState::Valid(tables) = load_text("[auto.rust-analyzer]\nminIntervalSecs = 600\n")
    else {
        panic!("valid");
    };
    let explicit = tables["rust-analyzer"].min_interval;
    assert_eq!(explicit, Duration::from_secs(600));
    assert_ne!(explicit, AutoConfig::default().min_interval);
}

#[test]
fn no_auto_table_is_valid_and_empty() {
    assert_eq!(load_text(""), ConfigState::Valid(BTreeMap::new()));
}

#[test]
fn missing_file_and_directory_read_as_missing() {
    let temp = tempfile::tempdir().unwrap();
    assert_eq!(
        auto_config::load(temp.path(), known, resident_row, no_delta),
        ConfigState::Missing
    );
    fs::create_dir(temp.path().join(".trellis")).unwrap();
    assert_eq!(
        auto_config::load(temp.path(), known, resident_row, no_delta),
        ConfigState::Missing
    );
}

#[test]
fn a_file_over_64_kib_is_too_large() {
    let text = format!("# {}\n", "x".repeat(auto_config::PRODUCERS_CONFIG_BYTES));
    assert_eq!(invalid(&text), auto_config::TOO_LARGE);
}

#[test]
fn a_symlink_or_a_non_regular_file_is_unreadable() {
    let temp = tempfile::tempdir().unwrap();
    fs::create_dir(temp.path().join(".trellis")).unwrap();
    fs::write(temp.path().join("real.toml"), "").unwrap();
    symlink(
        temp.path().join("real.toml"),
        temp.path().join(".trellis/producers.toml"),
    )
    .unwrap();
    assert_eq!(
        auto_config::load(temp.path(), known, resident_row, no_delta),
        ConfigState::Invalid(auto_config::UNREADABLE)
    );

    let other = tempfile::tempdir().unwrap();
    fs::create_dir_all(other.path().join(".trellis/producers.toml")).unwrap();
    assert_eq!(
        auto_config::load(other.path(), known, resident_row, no_delta),
        ConfigState::Invalid(auto_config::UNREADABLE)
    );
}

#[test]
fn a_syntax_error_is_reported() {
    assert_eq!(invalid("[auto.rust-analyzer\n"), auto_config::SYNTAX);
}

#[test]
fn deep_nesting_is_a_syntax_error_without_a_panic() {
    let text = format!("a = {}1{}\n", "[".repeat(5000), "]".repeat(5000));
    assert_eq!(invalid(&text), auto_config::SYNTAX);
}

#[test]
fn unknown_keys_are_schema_errors() {
    for text in [
        "[auto.rust-analyzer]\nenabled = true\ntrustProfile = \"trusted\"\n",
        "[auto.rust-analyzer]\nbatterySaver = false\n",
        "[other]\nx = 1\n",
        "version = 1\n",
        "[auto.rust-analyzer]\nenabled = \"yes\"\n",
    ] {
        assert_eq!(invalid(text), auto_config::SCHEMA, "{text}");
    }
}

#[test]
fn a_negative_integer_is_a_schema_error() {
    assert_eq!(
        invalid("[auto.rust-analyzer]\nquietSecs = -1\n"),
        auto_config::SCHEMA
    );
}

#[test]
fn an_unknown_producer_is_rejected() {
    assert_eq!(
        invalid("[auto.not-a-producer]\nenabled = true\n"),
        auto_config::UNKNOWN_PRODUCER
    );
}

#[test]
fn quiet_secs_out_of_range_is_rejected_not_clamped() {
    for value in [0, 3601] {
        assert_eq!(
            invalid(&format!("[auto.rust-analyzer]\nquietSecs = {value}\n")),
            auto_config::QUIET_RANGE
        );
    }
}

#[test]
fn min_interval_secs_out_of_range_is_rejected_not_clamped() {
    for value in [59, 86_401] {
        assert_eq!(
            invalid(&format!(
                "[auto.rust-analyzer]\nminIntervalSecs = {value}\n"
            )),
            auto_config::INTERVAL_RANGE
        );
    }
}

#[test]
fn one_invalid_table_invalidates_every_producer() {
    assert_eq!(
        invalid("[auto.rust-analyzer]\nenabled = true\n[auto.pyrefly]\nquietSecs = 0\n"),
        auto_config::QUIET_RANGE
    );
}

#[test]
fn resident_keys_are_read_for_a_producer_with_a_resident_row() {
    let ConfigState::Valid(tables) = load_text(
        "[auto.pyrefly]\nenabled = true\nresident = true\nresidentIdleSecs = 60\n\
         [auto.rust-analyzer]\nenabled = true\n",
    ) else {
        panic!("valid");
    };
    assert!(tables["pyrefly"].resident);
    assert_eq!(tables["pyrefly"].resident_idle, Duration::from_secs(60));
    assert!(!tables["rust-analyzer"].resident);
    assert_eq!(
        tables["rust-analyzer"].resident_idle,
        Duration::from_secs(600)
    );
}

#[test]
fn resident_needs_enabled_and_a_resident_row() {
    for text in [
        // No resident row.
        "[auto.rust-analyzer]\nenabled = true\nresident = true\n",
        // Not enabled.
        "[auto.pyrefly]\nresident = true\n",
        "[auto.pyrefly]\nenabled = false\nresident = true\n",
    ] {
        assert_eq!(invalid(text), auto_config::RESIDENT_UNSUPPORTED, "{text}");
    }
    // `resident = false` needs neither.
    assert!(matches!(
        load_text("[auto.rust-analyzer]\nresident = false\n"),
        ConfigState::Valid(_)
    ));
}

#[test]
fn resident_idle_out_of_range_is_rejected_not_clamped() {
    for value in [0, 59, 86_401] {
        let text = format!("[auto.pyrefly]\nenabled = true\nresidentIdleSecs = {value}\n");
        assert_eq!(invalid(&text), auto_config::RESIDENT_IDLE_RANGE, "{value}");
    }
    assert_eq!(
        invalid("[auto.pyrefly]\nresidentIdleSecs = \"600\"\n"),
        auto_config::SCHEMA
    );
}

/// A resident delta producer's table gets quiet 2 s, minimum interval 5 s and a 5 s floor
/// (#1417 A4); the same producer without `resident`, and a resident row that emits no deltas,
/// keep the ordinary defaults and the 60 s floor.
#[test]
fn a_resident_delta_table_gets_the_delta_cadence() {
    let parse =
        |text: &str| auto_config::parse(text, known, resident_row, |name| name == "pyrefly");
    let tables = parse("[auto.pyrefly]\nenabled = true\nresident = true\n").unwrap();
    assert_eq!(tables["pyrefly"].quiet, Duration::from_secs(2));
    assert_eq!(tables["pyrefly"].min_interval, Duration::from_secs(5));
    let tables =
        parse("[auto.pyrefly]\nenabled = true\nresident = true\nminIntervalSecs = 5\n").unwrap();
    assert_eq!(tables["pyrefly"].min_interval, Duration::from_secs(5));
    assert_eq!(
        parse("[auto.pyrefly]\nenabled = true\nresident = true\nminIntervalSecs = 4\n"),
        Err(auto_config::INTERVAL_RANGE)
    );
    let tables = parse("[auto.pyrefly]\nenabled = true\n").unwrap();
    assert_eq!(tables["pyrefly"].quiet, Duration::from_secs(60));
    assert_eq!(tables["pyrefly"].min_interval, Duration::from_secs(120));
    assert_eq!(
        parse("[auto.pyrefly]\nenabled = true\nminIntervalSecs = 5\n"),
        Err(auto_config::INTERVAL_RANGE)
    );
    let no_deltas = auto_config::parse(
        "[auto.pyrefly]\nenabled = true\nresident = true\n",
        known,
        resident_row,
        no_delta,
    )
    .unwrap();
    assert_eq!(no_deltas["pyrefly"].min_interval, Duration::from_secs(120));
}

// --- residentExcludeTasks (#1547) ---

fn java_known(name: &str) -> bool {
    matches!(name, "scip-java" | "pyrefly")
}

fn java_load(text: &str) -> ConfigState {
    let temp = tempfile::tempdir().unwrap();
    write(temp.path(), text);
    auto_config::load(temp.path(), java_known, |_| true, |_| true)
}

#[test]
fn a_resident_scip_java_table_takes_excluded_tasks() {
    let text = "[auto.scip-java]\nenabled = true\nresident = true\nresidentExcludeTasks = [\"bootBuildInfo\", \":app:autoLintGradle\"]\n";
    assert!(matches!(java_load(text), ConfigState::Valid(_)));
    assert_eq!(
        auto_config::resident_exclude_tasks(text, "scip-java"),
        Some(Ok(vec![
            "bootBuildInfo".to_owned(),
            ":app:autoLintGradle".to_owned()
        ]))
    );
    assert_eq!(
        auto_config::resident_exclude_tasks("[auto.scip-java]\n", "scip-java"),
        None
    );
    assert_eq!(
        auto_config::resident_exclude_tasks("not toml [", "scip-java"),
        None
    );
}

#[test]
fn excluded_tasks_are_refused_outside_a_resident_scip_java_table_or_when_invalid() {
    let state = |text: &str| match java_load(text) {
        ConfigState::Invalid(reason) => reason,
        other => panic!("expected invalid, got {other:?}"),
    };
    // Not resident, or not scip-java.
    assert_eq!(
        state("[auto.scip-java]\nenabled = true\nresidentExcludeTasks = [\"x\"]\n"),
        auto_config::EXCLUDE_UNSUPPORTED
    );
    assert_eq!(
        state("[auto.pyrefly]\nenabled = true\nresident = true\nresidentExcludeTasks = [\"x\"]\n"),
        auto_config::EXCLUDE_UNSUPPORTED
    );
    let resident = "[auto.scip-java]\nenabled = true\nresident = true\nresidentExcludeTasks = ";
    for bad in [
        "\"bootBuildInfo\"",
        "[1]",
        "[\"--offline\"]",
        "[\"a b\"]",
        "[\"a/b\"]",
        "[\"\"]",
        "[\"x\", \"x\"]",
    ] {
        assert_eq!(
            state(&format!("{resident}{bad}\n")),
            auto_config::EXCLUDE_INVALID,
            "{bad}"
        );
    }
    let seventeen: Vec<String> = (0..17).map(|i| format!("\"t{i}\"")).collect();
    assert_eq!(
        state(&format!("{resident}[{}]\n", seventeen.join(", "))),
        auto_config::EXCLUDE_INVALID
    );
    let sixteen: Vec<String> = (0..16).map(|i| format!("\"t{i}\"")).collect();
    assert!(matches!(
        java_load(&format!("{resident}[{}]\n", sixteen.join(", "))),
        ConfigState::Valid(_)
    ));
}
