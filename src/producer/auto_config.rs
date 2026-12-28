//! `.trellis/producers.toml` (#660, SD1, SD3): the per-producer opt-in to automatic re-runs.
//! The file can only enable and tune a re-run. It has no trust, executable or limit key: what a
//! run may do comes from the approval a manual run left (`approval.rs`). A bound that is out of
//! range rejects the whole file; nothing is clamped. `resident` and `residentIdleSecs` opt a
//! producer that has a resident row into keeping its server between automatic runs (#1420).

use serde::Deserialize;
use std::{collections::BTreeMap, io::ErrorKind, path::Path, time::Duration};

/// Where the file lives, relative to the checkout root.
pub(crate) const PATH: &str = ".trellis/producers.toml";
/// The most bytes read from the file.
pub(crate) const PRODUCERS_CONFIG_BYTES: usize = 65_536;

const DEFAULT_QUIET_SECS: u64 = 60;
const DEFAULT_MIN_INTERVAL_SECS: u64 = 120;
const QUIET_SECS: std::ops::RangeInclusive<u64> = 1..=3600;
const MIN_INTERVAL_SECS: std::ops::RangeInclusive<u64> = 60..=86_400;
/// The defaults and floor of a resident delta producer's table (#1417 A4, owner ruling
/// 2026-12-01): a delta run takes tens of milliseconds, so edit-to-fresh is bounded by the
/// cadence, not the producer.
const DELTA_QUIET_SECS: u64 = 2;
const DELTA_MIN_INTERVAL_SECS: u64 = 5;
const DELTA_MIN_INTERVAL_RANGE: std::ops::RangeInclusive<u64> = 5..=86_400;
const DEFAULT_RESIDENT_IDLE_SECS: u64 = 600;
const RESIDENT_IDLE_SECS: std::ops::RangeInclusive<u64> = 60..=86_400;

pub(crate) const TOO_LARGE: &str = "producers.toml too large";
pub(crate) const UNREADABLE: &str = "producers.toml unreadable";
pub(crate) const SYNTAX: &str = "producers.toml syntax error";
pub(crate) const SCHEMA: &str = "producers.toml schema error";
pub(crate) const UNKNOWN_PRODUCER: &str = "producers.toml unknown producer";
pub(crate) const QUIET_RANGE: &str = "producers.toml quietSecs out of range";
pub(crate) const INTERVAL_RANGE: &str = "producers.toml minIntervalSecs out of range";
pub(crate) const RESIDENT_UNSUPPORTED: &str = "producers.toml resident unsupported";
pub(crate) const RESIDENT_IDLE_RANGE: &str = "producers.toml residentIdleSecs out of range";
pub(crate) const EXCLUDE_UNSUPPORTED: &str = "producers.toml residentExcludeTasks unsupported";
pub(crate) const EXCLUDE_INVALID: &str = "producers.toml residentExcludeTasks invalid";
/// The producer whose resident builds take an exclusion list (#1547).
const EXCLUDE_PRODUCER: &str = "scip-java";

/// One producer's `[auto.<producer>]` table.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct AutoConfig {
    pub enabled: bool,
    /// How long the head must stay unchanged before a run may start.
    pub quiet: Duration,
    /// The least time between two automatic starts.
    pub min_interval: Duration,
    /// Defer a start while the host runs on battery.
    pub battery_gate: bool,
    /// Defer a start while the host's load is saturated.
    pub load_gate: bool,
    /// Keep the producer's resident server between automatic runs (#1420).
    pub resident: bool,
    /// How long an unused resident server stays up.
    pub resident_idle: Duration,
}

impl Default for AutoConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            quiet: Duration::from_secs(DEFAULT_QUIET_SECS),
            min_interval: Duration::from_secs(DEFAULT_MIN_INTERVAL_SECS),
            battery_gate: true,
            load_gate: true,
            resident: false,
            resident_idle: Duration::from_secs(DEFAULT_RESIDENT_IDLE_SECS),
        }
    }
}

impl AutoConfig {
    /// The times of a run without the resident server (#2001): its defaults, or a longer time
    /// from the table.
    pub(crate) fn without_server(self) -> Self {
        Self {
            quiet: self.quiet.max(Duration::from_secs(DEFAULT_QUIET_SECS)),
            min_interval: self
                .min_interval
                .max(Duration::from_secs(DEFAULT_MIN_INTERVAL_SECS)),
            ..self
        }
    }
}

/// What reading the file found.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum ConfigState {
    /// No file: every producer is off.
    Missing,
    /// The tables of the producers that have one.
    Valid(BTreeMap<String, AutoConfig>),
    /// The file was refused, for one of the closed reasons above.
    Invalid(&'static str),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Raw {
    #[serde(default)]
    auto: BTreeMap<String, RawAuto>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RawAuto {
    enabled: Option<bool>,
    quiet_secs: Option<u64>,
    min_interval_secs: Option<u64>,
    battery_gate: Option<bool>,
    load_gate: Option<bool>,
    resident: Option<bool>,
    resident_idle_secs: Option<u64>,
    resident_exclude_tasks: Option<toml::Value>,
}

/// Read and validate the file of the checkout at `root`. `known` says whether a producer name
/// is one this daemon runs, `resident` whether it has a resident row, and `delta` whether that
/// row emits delta batches (#1417).
pub(crate) fn load(
    root: &Path,
    known: impl Fn(&str) -> bool,
    resident: impl Fn(&str) -> bool,
    delta: impl Fn(&str) -> bool,
) -> ConfigState {
    let text =
        match crate::file_tree::SourceDir::open(root).and_then(|source| source.read_file(PATH)) {
            Ok(text) => text,
            Err(error) if error.kind() == ErrorKind::NotFound => return ConfigState::Missing,
            Err(error) if error.kind() == ErrorKind::FileTooLarge => {
                return ConfigState::Invalid(TOO_LARGE);
            }
            Err(_) => return ConfigState::Invalid(UNREADABLE),
        };
    match parse(&text, known, resident, delta) {
        Ok(tables) => ConfigState::Valid(tables),
        Err(reason) => ConfigState::Invalid(reason),
    }
}

pub(crate) fn parse(
    text: &str,
    known: impl Fn(&str) -> bool,
    resident_row: impl Fn(&str) -> bool,
    delta_row: impl Fn(&str) -> bool,
) -> Result<BTreeMap<String, AutoConfig>, &'static str> {
    if text.len() > PRODUCERS_CONFIG_BYTES {
        return Err(TOO_LARGE);
    }
    let table = text.parse::<toml::Table>().map_err(|_| SYNTAX)?;
    let raw: Raw = table.try_into().map_err(|_| SCHEMA)?;
    let mut tables = BTreeMap::new();
    for (name, auto) in raw.auto {
        if !known(&name) {
            return Err(UNKNOWN_PRODUCER);
        }
        let enabled = auto.enabled.unwrap_or(false);
        let resident = auto.resident.unwrap_or(false);
        if resident && !(enabled && resident_row(&name)) {
            return Err(RESIDENT_UNSUPPORTED);
        }
        // A resident delta producer's runs get the lower defaults and floor (#1417 A4).
        let deltas = resident && delta_row(&name);
        let (default_quiet, default_interval, interval_range) = if deltas {
            (
                DELTA_QUIET_SECS,
                DELTA_MIN_INTERVAL_SECS,
                DELTA_MIN_INTERVAL_RANGE,
            )
        } else {
            (
                DEFAULT_QUIET_SECS,
                DEFAULT_MIN_INTERVAL_SECS,
                MIN_INTERVAL_SECS,
            )
        };
        let quiet = auto.quiet_secs.unwrap_or(default_quiet);
        if !QUIET_SECS.contains(&quiet) {
            return Err(QUIET_RANGE);
        }
        let interval = auto.min_interval_secs.unwrap_or(default_interval);
        if !interval_range.contains(&interval) {
            return Err(INTERVAL_RANGE);
        }
        // A resident scip-java server's excluded Gradle tasks (#1547, owner ruling (b)): only
        // with `resident = true` on scip-java, and only valid task names. The plan reads the
        // list (`java.residentExcludeTasks`); here it is only checked.
        if let Some(tasks) = &auto.resident_exclude_tasks {
            if !(resident && name == EXCLUDE_PRODUCER) {
                return Err(EXCLUDE_UNSUPPORTED);
            }
            exclude_tasks(tasks)?;
        }
        let idle = auto
            .resident_idle_secs
            .unwrap_or(DEFAULT_RESIDENT_IDLE_SECS);
        if !RESIDENT_IDLE_SECS.contains(&idle) {
            return Err(RESIDENT_IDLE_RANGE);
        }
        tables.insert(
            name,
            AutoConfig {
                enabled,
                quiet: Duration::from_secs(quiet),
                min_interval: Duration::from_secs(interval),
                battery_gate: auto.battery_gate.unwrap_or(true),
                load_gate: auto.load_gate.unwrap_or(true),
                resident,
                resident_idle: Duration::from_secs(idle),
            },
        );
    }
    Ok(tables)
}

/// A `residentExcludeTasks` value, checked: an array of at most 16 distinct Gradle task names or
/// paths (`java_driver::valid_task_name`). Anything else is [`EXCLUDE_INVALID`], never clamped.
fn exclude_tasks(value: &toml::Value) -> Result<Vec<String>, &'static str> {
    use super::java_driver::{MAX_EXCLUDED_TASKS, valid_task_name};
    let items = value.as_array().ok_or(EXCLUDE_INVALID)?;
    if items.len() > MAX_EXCLUDED_TASKS {
        return Err(EXCLUDE_INVALID);
    }
    let mut tasks: Vec<String> = Vec::with_capacity(items.len());
    for item in items {
        let task = item.as_str().filter(|task| valid_task_name(task));
        match task {
            Some(task) if !tasks.iter().any(|seen| seen == task) => tasks.push(task.to_owned()),
            _ => return Err(EXCLUDE_INVALID),
        }
    }
    Ok(tasks)
}

/// `producer`'s `residentExcludeTasks` in the file `text`, checked as [`parse`] checks it:
/// `None` when the file cannot be read as TOML or names none, `Some(Err)` for a value `parse`
/// refuses. The plan derives `java.residentExcludeTasks` from it (#1547).
pub(crate) fn resident_exclude_tasks(
    text: &str,
    producer: &str,
) -> Option<Result<Vec<String>, &'static str>> {
    if text.len() > PRODUCERS_CONFIG_BYTES {
        return None;
    }
    let table = text.parse::<toml::Table>().ok()?;
    let value = table
        .get("auto")?
        .as_table()?
        .get(producer)?
        .as_table()?
        .get("residentExcludeTasks")?;
    Some(exclude_tasks(value))
}
