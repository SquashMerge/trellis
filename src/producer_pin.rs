//! The checked-in producer pin: the identity a declared producer must equal, and the
//! registry it is read from. The registry is two checked-in JSON profiles compiled in with
//! `include_str!`, the reference producers' language table and the compile-time host
//! target. It reads no file, environment variable or configuration at run time.
use crate::{
    batch_descriptor::{DescriptorProducer, IdentityKind},
    scip_raw::ScipCaptureError,
    scip_vocab::{REFERENCE_TRUST_ORIGIN, SYNTHETIC_TRUST_ORIGIN, admission, hexhash},
    semantic_records::{self, Language, PositionEncoding, SemanticKind},
};
use serde::Deserialize;
use std::sync::OnceLock;

#[derive(Deserialize)]
struct Hardware {
    #[serde(rename = "profileId")]
    profile_id: String,
    #[serde(rename = "semanticProducers")]
    semantic_producers: Vec<HardwareProducer>,
}
#[derive(Deserialize)]
struct HardwareProducer {
    name: String,
    version: String,
    #[serde(rename = "executableHash")]
    executable_hash: String,
    #[serde(rename = "targetPins", default)]
    target_pins: Vec<HardwareTargetPin>,
    #[serde(rename = "positionEncoding")]
    position_encoding: Option<String>,
    #[serde(rename = "installMethod", default)]
    install_method: Option<String>,
    /// A qualified delta mode (#1417 A3; rust-analyzer's, #1419 A4; Pyrefly's, #1508 A4),
    /// whose shape depends on the producer.
    #[serde(rename = "deltaMode", default)]
    delta_mode: Option<serde_json::Value>,
}

/// A pin's qualified delta mode (#1417 A3, amending Decision 0017 item 5): the resident driver
/// and the TypeScript version an equality-harness result qualified, for each target it was
/// qualified on (#1558). Changing either, the pin or the target re-qualifies it.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DeltaMode {
    /// Target triple to the SHA-256 of the compiled-in driver qualified on it.
    pub driver_sha256: std::collections::BTreeMap<String, String>,
    pub typescript_version: String,
    pub qualification: Qualification,
}

/// A released native driver's qualified delta mode: rust-analyzer's (#1419 A4) and Pyrefly's
/// (#1508 A4), each amending Decision 0017 item 5. It names the driver sources an
/// equality-harness result qualified, the released driver's SHA-256 for each target it was
/// qualified on, and the engine version it was built for, which the record names under its own
/// key (`rustAnalyzerVersion`, `pyreflyVersion`). A re-pin, a driver change or another engine
/// re-qualifies it.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NativeDeltaMode {
    /// `drivers/<driver>`'s sources as build.rs hashes them.
    pub driver_source_sha256: String,
    /// Target triple to the released driver binary's SHA-256.
    pub driver_sha256: std::collections::BTreeMap<String, String>,
    /// The engine version, as the record's version key names it.
    pub engine_version: String,
    pub qualification: Qualification,
}

/// A producer with a released native resident driver: its pin name, the key its delta mode
/// names its engine version under, and its driver sources' hash in this build.
pub const NATIVE_DRIVERS: [(&str, &str, &str); 2] = [
    (
        "rust-analyzer",
        "rustAnalyzerVersion",
        RUST_ANALYZER_DRIVER_SOURCE_SHA256,
    ),
    ("pyrefly", "pyreflyVersion", PYREFLY_DRIVER_SOURCE_SHA256),
];

/// `value`, a native delta mode record whose engine version is under `version_key`.
fn native_delta_mode(mut value: serde_json::Value, version_key: &str) -> Option<NativeDeltaMode> {
    let object = value.as_object_mut()?;
    let version = object.remove(version_key)?;
    object.insert("engineVersion".to_owned(), version);
    serde_json::from_value(value).ok()
}

/// scip-java's qualified delta mode (#1547, amending Decision 0017 item 5): the resident driver
/// (`java_driver.rs` and its Gradle init script, as build.rs hashes them) and the launcher an
/// equality-harness result qualified. The launcher is the pin's own (its embedded Gradle and
/// javac plugins and its aggregator are what the driver runs), for each target it was qualified
/// on (#1558). A re-pin, a driver change or another target
/// re-qualifies it.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct JavaDeltaMode {
    /// Target triple to the SHA-256 of the compiled-in driver qualified on it.
    pub driver_sha256: std::collections::BTreeMap<String, String>,
    pub launcher_sha256: String,
    pub qualification: Qualification,
}

/// The harness result a delta mode records.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Qualification {
    pub harness_version: u32,
    pub recorded_on: String,
    pub corpora: Vec<String>,
    pub steps: u64,
    pub result: String,
}

/// The driver a delta mode qualifies on `target` (#1558): the hash its `driverSha256` records
/// for the target, when its harness result passed. Every producer's record keys its driver by
/// target, so a target nobody ran the harness on has no qualified delta mode, whatever the
/// driver; the producer keeps its batch command there.
pub fn qualified_driver<'a>(
    driver_sha256: &'a std::collections::BTreeMap<String, String>,
    qualification: &Qualification,
    target: &str,
) -> Option<&'a str> {
    (qualification.result == "passed")
        .then(|| driver_sha256.get(target))
        .flatten()
        .map(String::as_str)
}

/// The target this build was compiled for (build.rs).
pub const BUILD_TARGET: &str = env!("TRELLIS_BUILD_TARGET");
/// The SHA-256 of the resident scip-typescript driver compiled into this build (build.rs).
pub const SCIP_TYPESCRIPT_DRIVER_SHA256: &str = env!("TRELLIS_TS_DRIVER_SHA256");
/// The SHA-256 of the rust-analyzer driver's sources in this checkout (build.rs, #1419).
pub const RUST_ANALYZER_DRIVER_SOURCE_SHA256: &str = env!("TRELLIS_RA_DRIVER_SOURCE_SHA256");
/// The SHA-256 of the Pyrefly driver's sources in this checkout (build.rs, #1508).
pub const PYREFLY_DRIVER_SOURCE_SHA256: &str = env!("TRELLIS_PYREFLY_DRIVER_SOURCE_SHA256");
#[derive(Deserialize)]
struct HardwareTargetPin {
    target: String,
    #[serde(rename = "executableHash")]
    executable_hash: String,
    /// What this target's binary reports as its version (#1498).
    version: String,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SyntheticProfile {
    profile_id: String,
    identity_kind: String,
    generator: SyntheticGenerator,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SyntheticGenerator {
    name: String,
    version: String,
    source_sha256: String,
    position_encoding: String,
    languages: Vec<String>,
}

/// One target's entry of a producer pinned per target (Decision 0017 Amendment 6): the hash of
/// that target's binary and the version text it reports (#1498).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TargetPin {
    pub target: String,
    pub executable_hash: String,
    pub version: String,
}

/// A producer identity fixed by a checked-in profile, never by the descriptor that names it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PinnedProducer {
    pub name: String,
    /// A producer with `target_pins` carries the host target's entry here, like
    /// `executable_hash` (#1498).
    pub version: String,
    pub identity_kind: IdentityKind,
    /// For `generatorSource` identities this is the SHA-256 of the generator source. A producer
    /// with `target_pins` carries the host target's entry here, or the reference host's value
    /// on a target with no entry, where only a pickup can name it.
    pub executable_hash: String,
    /// For a producer whose binary differs per target (Decision 0017 Amendment 6). Empty for
    /// one pinned by a single hash.
    pub target_pins: Vec<TargetPin>,
    pub position_encoding: u8,
    pub languages: Vec<String>,
    pub trust_origin: &'static str,
    pub profile_id: String,
}

impl PinnedProducer {
    /// The pin of `target`, or `None` when no pin covers it.
    pub fn target_pin(&self, target: &str) -> Option<&TargetPin> {
        self.target_pins.iter().find(|pin| pin.target == target)
    }

    /// The hash pinned for `target`, or `None` when no pin covers it.
    pub fn target_hash(&self, target: &str) -> Option<&str> {
        self.target_pin(target)
            .map(|pin| pin.executable_hash.as_str())
    }

    pub fn producer(&self) -> semantic_records::Producer {
        semantic_records::Producer {
            id: self.name.clone(),
            version: self.version.clone(),
            executable_hash: self.executable_hash.clone(),
            kind: SemanticKind::Semantic,
            languages: self
                .languages
                .iter()
                .filter_map(|language| semantic_language(language))
                .collect(),
            position_encoding: match self.position_encoding {
                1 => PositionEncoding::Utf8,
                2 => PositionEncoding::Utf16,
                _ => PositionEncoding::UnicodeScalar,
            },
        }
    }
}

struct Profiles {
    reference: Vec<PinnedProducer>,
    /// `(producer name, installMethod)` of the reference rows, as captured.
    install_methods: Vec<(String, String)>,
    /// `(producer name, deltaMode)` of the reference rows that record one.
    delta_modes: Vec<(String, DeltaMode)>,
    /// `(producer name, deltaMode)` of the native drivers' reference rows that record one.
    native_delta_modes: Vec<(String, NativeDeltaMode)>,
    /// scip-java's, when its reference row records one (#1547).
    java_delta_mode: Option<JavaDeltaMode>,
    synthetic: PinnedProducer,
}

fn semantic_language(name: &str) -> Option<Language> {
    match name {
        "java" => Some(Language::Java),
        "rust" => Some(Language::Rust),
        "python" => Some(Language::Python),
        "javascript" => Some(Language::Javascript),
        "typescript" => Some(Language::Typescript),
        _ => None,
    }
}

fn encoding_code(name: &str) -> Option<u8> {
    match name {
        "utf8" => Some(1),
        "utf16" => Some(2),
        "unicodeScalar" => Some(3),
        _ => None,
    }
}

/// The languages each real reference producer covers, in contract order (#22).
pub fn producer_languages(producer_id: &str) -> Option<&'static [&'static str]> {
    match producer_id {
        "scip-java" => Some(&["java"]),
        "scip-typescript" => Some(&["javascript", "typescript"]),
        "pyrefly" => Some(&["python"]),
        "rust-analyzer" => Some(&["rust"]),
        _ => None,
    }
}

/// The host's target name: the toolchain triple on the operating systems Trellis ships for.
pub(crate) fn host_target() -> String {
    let arch = std::env::consts::ARCH;
    match std::env::consts::OS {
        "macos" => format!("{arch}-apple-darwin"),
        "linux" => format!("{arch}-unknown-linux-gnu"),
        os => format!("{arch}-{os}"),
    }
}

/// `producer`'s pin as `target` sees it, or `None` for a row that isn't a usable reference pin.
fn reference_pin(
    producer: &HardwareProducer,
    profile_id: &str,
    target: &str,
) -> Option<PinnedProducer> {
    let languages = producer_languages(&producer.name)?;
    let target_pins: Vec<_> = producer
        .target_pins
        .iter()
        .map(|pin| TargetPin {
            target: pin.target.clone(),
            executable_hash: pin.executable_hash.clone(),
            version: pin.version.clone(),
        })
        .collect();
    let mut pinned = PinnedProducer {
        name: producer.name.clone(),
        version: producer.version.clone(),
        identity_kind: IdentityKind::Executable,
        executable_hash: producer.executable_hash.clone(),
        target_pins,
        position_encoding: encoding_code(producer.position_encoding.as_deref()?)?,
        languages: languages.iter().map(|l| (*l).to_owned()).collect(),
        trust_origin: REFERENCE_TRUST_ORIGIN,
        profile_id: profile_id.to_owned(),
    };
    // The host target's binary and the version text it reports (#1498): an artifact carries
    // that text in `ToolInfo.version`, and a batch that records the pin's text is checked
    // against it.
    if let Some(pin) = pinned.target_pin(target).cloned() {
        pinned.executable_hash = pin.executable_hash;
        pinned.version = pin.version;
    }
    let valid = hexhash(&producer.executable_hash)
        && pinned
            .target_pins
            .iter()
            .all(|pin| hexhash(&pin.executable_hash) && !pin.version.is_empty());
    valid.then_some(pinned)
}

fn profiles() -> Result<&'static Profiles, ScipCaptureError> {
    static PROFILES: OnceLock<Option<Profiles>> = OnceLock::new();
    PROFILES
        .get_or_init(load_profiles)
        .as_ref()
        .ok_or_else(|| admission("checked-in producer profile"))
}

fn load_profiles() -> Option<Profiles> {
    let hardware: Hardware = serde_json::from_str(include_str!(
        "../docs/semantic-evidence/hardware/mac-mini-m5-pro-v1.json"
    ))
    .ok()?;
    let synthetic: SyntheticProfile = serde_json::from_str(include_str!(
        "../docs/semantic-evidence/synthetic-profiles/trellis-synthetic-scip-v1.json"
    ))
    .ok()?;
    let host = host_target();
    let reference = hardware
        .semantic_producers
        .iter()
        .filter_map(|producer| reference_pin(producer, &hardware.profile_id, &host))
        .collect();
    let install_methods = hardware
        .semantic_producers
        .iter()
        .filter_map(|producer| Some((producer.name.clone(), producer.install_method.clone()?)))
        .collect();
    let mut delta_modes = Vec::new();
    let mut native_delta_modes = Vec::new();
    let mut java_delta_mode = None;
    for producer in &hardware.semantic_producers {
        let Some(value) = producer.delta_mode.clone() else {
            continue;
        };
        if producer.name == "scip-java" {
            java_delta_mode = Some(serde_json::from_value(value).ok()?);
        } else if let Some((name, key, _)) = NATIVE_DRIVERS
            .iter()
            .find(|(name, ..)| *name == producer.name)
        {
            native_delta_modes.push(((*name).to_owned(), native_delta_mode(value, key)?));
        } else {
            delta_modes.push((producer.name.clone(), serde_json::from_value(value).ok()?));
        }
    }
    let generator = synthetic.generator;
    if synthetic.identity_kind != "generatorSource"
        || !hexhash(&generator.source_sha256)
        || generator
            .languages
            .iter()
            .any(|language| semantic_language(language).is_none())
    {
        return None;
    }
    Some(Profiles {
        reference,
        install_methods,
        delta_modes,
        native_delta_modes,
        java_delta_mode,
        synthetic: PinnedProducer {
            name: generator.name,
            version: generator.version,
            identity_kind: IdentityKind::GeneratorSource,
            executable_hash: generator.source_sha256,
            target_pins: Vec::new(),
            position_encoding: encoding_code(&generator.position_encoding)?,
            languages: generator.languages,
            trust_origin: SYNTHETIC_TRUST_ORIGIN,
            profile_id: synthetic.profile_id,
        },
    })
}

/// The reference profile row's `installMethod` for a producer id, as captured (#880).
pub fn reference_install_method(producer_id: &str) -> Option<&'static str> {
    profiles()
        .ok()?
        .install_methods
        .iter()
        .find(|(name, _)| name == producer_id)
        .map(|(_, method)| method.as_str())
}

/// The delta mode `pin`'s reference row records (#1417 A3), whatever driver it names.
pub fn delta_mode(pin: &PinnedProducer) -> Option<DeltaMode> {
    let profiles = profiles().ok()?;
    if pin.trust_origin != REFERENCE_TRUST_ORIGIN {
        return None;
    }
    profiles
        .delta_modes
        .iter()
        .find(|(name, _)| *name == pin.name)
        .map(|(_, mode)| mode.clone())
}

/// The native driver's delta mode (#1419 A4, #1508 A4), when `pin` is the reference pin of a
/// producer with a native driver and records one.
pub fn native_delta_mode_of(pin: &PinnedProducer) -> Option<NativeDeltaMode> {
    let profiles = profiles().ok()?;
    if pin.trust_origin != REFERENCE_TRUST_ORIGIN {
        return None;
    }
    profiles
        .native_delta_modes
        .iter()
        .find(|(name, _)| *name == pin.name)
        .map(|(_, mode)| mode.clone())
}

/// scip-java's delta mode (#1547), when `pin` is its reference pin and records one.
pub fn java_delta_mode(pin: &PinnedProducer) -> Option<JavaDeltaMode> {
    let profiles = profiles().ok()?;
    if pin.trust_origin != REFERENCE_TRUST_ORIGIN || pin.name != "scip-java" {
        return None;
    }
    profiles.java_delta_mode.clone()
}

/// The SHA-256 of the resident scip-java driver compiled into this build (build.rs, #1547).
pub const JAVA_DRIVER_SHA256: &str = env!("TRELLIS_JAVA_DRIVER_SHA256");

/// Whether `pin`'s scip-java delta mode qualifies this build's resident driver (#1547): it names
/// the compiled-in driver for this build's target (#1558) and the pin's own launcher, and
/// passed. Without one, scip-java's
/// resident row is not used. A test-support build also qualifies it when
/// `TRELLIS_TEST_JAVA_DRIVER_QUALIFIED` is set, so a daemon's resident Java runs can be tested
/// against a driver this checkout has not qualified yet.
pub fn java_delta_qualified(pin: &PinnedProducer) -> bool {
    java_delta_qualified_on(pin, BUILD_TARGET)
}

/// [`java_delta_qualified`] for a build of `target`.
pub fn java_delta_qualified_on(pin: &PinnedProducer, target: &str) -> bool {
    #[cfg(feature = "test-support")]
    if pin.name == "scip-java" && std::env::var_os("TRELLIS_TEST_JAVA_DRIVER_QUALIFIED").is_some() {
        return true;
    }
    java_delta_mode(pin).is_some_and(|mode| {
        mode.launcher_sha256 == pin.executable_hash
            && qualified_driver(&mode.driver_sha256, &mode.qualification, target)
                == Some(JAVA_DRIVER_SHA256)
    })
}

/// Whether `mode` was recorded for `pin`'s engine: its version text is the pin's, as some
/// pinned target reports it (#1498: the text differs between targets of one release). The
/// driver hash per target ties the record to this target's bytes.
fn names_pin_version(mode: &NativeDeltaMode, pin: &PinnedProducer) -> bool {
    mode.engine_version == pin.version
        || pin
            .target_pins
            .iter()
            .any(|target| target.version == mode.engine_version)
}

/// Whether the native driver whose SHA-256 is `driver_sha256` is qualified for `pin` on this
/// build's target (#1419, #1508): the pin's delta mode names it for the target, was recorded
/// for the pin's engine, and passed. Without one, the producer's resident row is not used.
pub fn native_driver_qualified(pin: &PinnedProducer, driver_sha256: &str) -> bool {
    native_delta_mode_of(pin).is_some_and(|mode| {
        names_pin_version(&mode, pin)
            && qualified_driver(&mode.driver_sha256, &mode.qualification, BUILD_TARGET)
                == Some(driver_sha256)
    })
}

/// Whether `pin` declares a qualified delta mode (#1416), so a Trellis run of it may submit a
/// delta batch. A pin qualifies only with a recorded equality-harness result for it, which the
/// pin's `deltaMode` record carries (#1417 A3), and only for the driver compiled into this
/// build, on a target the record names (#1558): a driver change ships with a new harness
/// record, and another target is qualified by its own run. A native driver's (rust-analyzer's,
/// #1419 A4; Pyrefly's, #1508 A4) names a released driver for this build's target, for the
/// pin's engine; the run checks the installed driver's hash against it. The test-support build
/// qualifies the synthetic stand-in, so delta runs can be tested without a real delta producer,
/// and rust-analyzer or Pyrefly when a test names its driver binary in `TRELLIS_TEST_RA_DRIVER`
/// or `TRELLIS_TEST_PYREFLY_DRIVER`; with `TRELLIS_TEST_RESIDENT_DRIVER=unqualified` it
/// qualifies nothing, so a daemon's runs on an unqualified target can be tested (#1575). The
/// environment reads are test-support only.
pub fn delta_qualified(pin: &PinnedProducer) -> bool {
    delta_qualified_on(pin, BUILD_TARGET)
}

/// [`delta_qualified`] for a build of `target`.
pub fn delta_qualified_on(pin: &PinnedProducer, target: &str) -> bool {
    #[cfg(feature = "test-support")]
    if std::env::var("TRELLIS_TEST_RESIDENT_DRIVER").as_deref() == Ok("unqualified") {
        return false;
    }
    #[cfg(feature = "test-support")]
    if pin.trust_origin == SYNTHETIC_TRUST_ORIGIN
        || (pin.name == "rust-analyzer" && std::env::var_os("TRELLIS_TEST_RA_DRIVER").is_some())
        || (pin.name == "pyrefly" && std::env::var_os("TRELLIS_TEST_PYREFLY_DRIVER").is_some())
    {
        return true;
    }
    if pin.name == "scip-java" {
        return java_delta_qualified_on(pin, target);
    }
    if NATIVE_DRIVERS.iter().any(|(name, ..)| *name == pin.name) {
        return native_delta_mode_of(pin).is_some_and(|mode| {
            names_pin_version(&mode, pin)
                && qualified_driver(&mode.driver_sha256, &mode.qualification, target).is_some()
        });
    }
    delta_mode(pin).is_some_and(|mode| {
        qualified_driver(&mode.driver_sha256, &mode.qualification, target)
            == Some(SCIP_TYPESCRIPT_DRIVER_SHA256)
    })
}

/// The pin for a producer id, as the store re-derives it from stored rows.
pub fn pinned_producer_by_id(producer_id: &str) -> Option<PinnedProducer> {
    let profiles = profiles().ok()?;
    if profiles.synthetic.name == producer_id {
        return Some(profiles.synthetic.clone());
    }
    profiles
        .reference
        .iter()
        .find(|pinned| pinned.name == producer_id)
        .cloned()
}

/// The checked-in pin that a declared producer must equal in every field.
pub fn pinned_producer(
    trust_origin: &str,
    profile_id: &str,
    declared: &DescriptorProducer,
) -> Result<PinnedProducer, ScipCaptureError> {
    let pinned = pinned_identity(trust_origin, profile_id, declared)?;
    exact_version(pinned, declared)
}

/// `pinned`, when `declared` names its version: the host target's, for a producer pinned per
/// target (#1498).
fn exact_version(
    pinned: PinnedProducer,
    declared: &DescriptorProducer,
) -> Result<PinnedProducer, ScipCaptureError> {
    if pinned.version != declared.version {
        return Err(admission("producer profile pin"));
    }
    Ok(pinned)
}

/// The pin of a batch Trellis ran itself on an executable it verified by hash (#1126). Every
/// field but the version must equal the pin, the executable hash being the host target's. The
/// version is the one the descriptor records, which is what that binary reported, so a producer
/// or target with no pinned text for that binary still admits its runs.
pub fn pinned_producer_reporting_version(
    trust_origin: &str,
    profile_id: &str,
    declared: &DescriptorProducer,
) -> Result<PinnedProducer, ScipCaptureError> {
    let mut pinned = pinned_identity(trust_origin, profile_id, declared)?;
    if pinned.identity_kind != IdentityKind::Executable || declared.version.is_empty() {
        return Err(admission("producer profile pin"));
    }
    pinned.version.clone_from(&declared.version);
    Ok(pinned)
}

/// The pin `declared` names, when every field but the version equals it.
fn pinned_identity(
    trust_origin: &str,
    profile_id: &str,
    declared: &DescriptorProducer,
) -> Result<PinnedProducer, ScipCaptureError> {
    let profiles = profiles()?;
    let pinned = match trust_origin {
        REFERENCE_TRUST_ORIGIN => profiles
            .reference
            .iter()
            .find(|pinned| pinned.name == declared.name)
            .ok_or_else(|| admission("producer not pinned"))?,
        SYNTHETIC_TRUST_ORIGIN => &profiles.synthetic,
        _ => return Err(admission("producer profile pin")),
    };
    same_identity(pinned, profile_id, declared)
}

/// `pinned`, when `declared` equals it in every field but the version.
fn same_identity(
    pinned: &PinnedProducer,
    profile_id: &str,
    declared: &DescriptorProducer,
) -> Result<PinnedProducer, ScipCaptureError> {
    if pinned.profile_id != profile_id
        || pinned.name != declared.name
        || pinned.identity_kind != declared.identity_kind
        || pinned.executable_hash != declared.executable_hash
        || pinned.position_encoding != declared.position_encoding
        || pinned.languages != declared.languages
    {
        return Err(admission("producer profile pin"));
    }
    Ok(pinned.clone())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scip_raw;
    use serde_json::Value;
    /// The targets Trellis releases.
    const RELEASE_TARGETS: [&str; 3] = [
        "aarch64-apple-darwin",
        "x86_64-unknown-linux-gnu",
        "aarch64-unknown-linux-gnu",
    ];
    fn declared(pinned: &PinnedProducer) -> DescriptorProducer {
        DescriptorProducer {
            name: pinned.name.clone(),
            version: pinned.version.clone(),
            identity_kind: pinned.identity_kind,
            executable_hash: pinned.executable_hash.clone(),
            position_encoding: pinned.position_encoding,
            languages: pinned.languages.clone(),
        }
    }
    #[test]
    fn synthetic_profile_pins_generator_identity() {
        let synthetic = pinned_producer_by_id("trellis-synthetic-scip").unwrap();
        let profile: Value = serde_json::from_str(include_str!(
            "../docs/semantic-evidence/synthetic-profiles/trellis-synthetic-scip-v1.json"
        ))
        .unwrap();
        assert_eq!(synthetic.identity_kind, IdentityKind::GeneratorSource);
        assert_eq!(synthetic.trust_origin, "syntheticProfile");
        assert_eq!(synthetic.profile_id, "trellis-synthetic-scip-v1");
        assert_eq!(synthetic.version, "1");
        assert_eq!(synthetic.position_encoding, 1);
        assert_eq!(
            synthetic.languages,
            ["java", "rust", "python", "javascript"]
        );
        assert_eq!(
            synthetic.executable_hash,
            profile["generator"]["sourceSha256"].as_str().unwrap()
        );
        assert_eq!(
            synthetic.executable_hash,
            scip_raw::sha(include_bytes!(
                "../tools/semantic-contract/generate-performance-scip.py"
            ))
        );
        let producer = synthetic.producer();
        assert_eq!(producer.id, "trellis-synthetic-scip");
        assert_eq!(producer.executable_hash, synthetic.executable_hash);
        assert_eq!(producer.languages.len(), 4);
        assert_eq!(producer.position_encoding, PositionEncoding::Utf8);
        assert_eq!(
            pinned_producer(
                "syntheticProfile",
                &synthetic.profile_id,
                &declared(&synthetic)
            )
            .unwrap(),
            synthetic
        );
    }
    #[test]
    fn reference_profile_producers_are_unchanged() {
        let profile: Hardware = serde_json::from_str(include_str!(
            "../docs/semantic-evidence/hardware/mac-mini-m5-pro-v1.json"
        ))
        .unwrap();
        for (id, languages, semantic_languages) in [
            ("scip-java", &["java"][..], vec![Language::Java]),
            (
                "scip-typescript",
                &["javascript", "typescript"][..],
                vec![Language::Javascript, Language::Typescript],
            ),
            ("pyrefly", &["python"][..], vec![Language::Python]),
            ("rust-analyzer", &["rust"][..], vec![Language::Rust]),
        ] {
            let row = profile
                .semantic_producers
                .iter()
                .find(|p| p.name == id)
                .unwrap();
            let pinned = pinned_producer_by_id(id).unwrap();
            let encoding = match row.position_encoding.as_deref().unwrap() {
                "utf8" => (1, PositionEncoding::Utf8),
                "utf16" => (2, PositionEncoding::Utf16),
                _ => (3, PositionEncoding::UnicodeScalar),
            };
            assert_eq!(producer_languages(id), Some(languages));
            assert_eq!(pinned.identity_kind, IdentityKind::Executable);
            assert_eq!(pinned.trust_origin, "referenceProfile");
            assert_eq!(pinned.profile_id, profile.profile_id);
            assert_eq!(pinned.position_encoding, encoding.0);
            assert_eq!(pinned.languages, languages);
            let host = row
                .target_pins
                .iter()
                .find(|pin| pin.target == host_target());
            let expected_hash = host.map_or(&row.executable_hash, |pin| &pin.executable_hash);
            let expected_version = host.map_or(&row.version, |pin| &pin.version);
            assert_eq!(
                pinned.producer(),
                semantic_records::Producer {
                    id: id.into(),
                    version: expected_version.clone(),
                    executable_hash: expected_hash.clone(),
                    kind: SemanticKind::Semantic,
                    languages: semantic_languages,
                    position_encoding: encoding.1,
                }
            );
            assert_eq!(
                pinned_producer("referenceProfile", &profile.profile_id, &declared(&pinned))
                    .unwrap(),
                pinned
            );
        }
        assert_eq!(pinned_producer_by_id("scip-unknown"), None);
        assert_eq!(producer_languages("scip-unknown"), None);
    }
    /// A driver change ships only with a new harness record (#1417 A3): the scip-typescript pin's
    /// delta mode names the driver compiled into this build for every target it qualifies
    /// (#1558), with a passed qualification.
    #[test]
    fn the_scip_typescript_delta_mode_names_the_compiled_driver() {
        let pin = pinned_producer_by_id("scip-typescript").unwrap();
        let mode = delta_mode(&pin).expect("scip-typescript records a delta mode");
        assert!(!mode.driver_sha256.is_empty());
        for (target, sha) in &mode.driver_sha256 {
            assert_eq!(
                sha, SCIP_TYPESCRIPT_DRIVER_SHA256,
                "the resident driver changed: re-run tools/resident-ts/harness.mjs on {target} and record its result"
            );
        }
        assert_eq!(mode.qualification.result, "passed");
        assert_eq!(
            delta_qualified(&pin),
            mode.driver_sha256.contains_key(BUILD_TARGET)
        );
        // A reference pin with no record is not qualified, whichever real producers are.
        let unrecorded = PinnedProducer {
            name: "scip-unrecorded".to_owned(),
            ..pin
        };
        assert_eq!(delta_mode(&unrecorded), None);
        assert!(!delta_qualified(&unrecorded));
    }

    /// The negative control, whichever real producers are qualified: scip-typescript's record
    /// form rejects another producer's record.
    #[test]
    fn the_scip_typescript_form_rejects_a_native_record() {
        let record = serde_json::json!({
            "driverSourceSha256": "a".repeat(64),
            "driverSha256": {"aarch64-apple-darwin": "b".repeat(64)},
            "pyreflyVersion": "1.6.0-dev.2",
            "qualification": {"harnessVersion": 1, "recordedOn": "2026-12-03",
                "corpora": ["probe"], "steps": 3, "result": "passed"},
        });
        assert!(serde_json::from_value::<DeltaMode>(record).is_err());
    }

    /// The harness qualified scip-typescript's delta mode on every release target (#1558,
    /// #1554): a build for one may submit deltas.
    #[test]
    fn scip_typescript_deltas_are_qualified_on_a_recorded_target() {
        let pin = pinned_producer_by_id("scip-typescript").unwrap();
        for target in RELEASE_TARGETS {
            assert!(delta_qualified_on(&pin, target), "{target}");
        }
    }

    /// A build for a target the record does not name has no qualified delta mode (#1558).
    #[test]
    fn scip_typescript_deltas_are_not_qualified_on_an_unrecorded_target() {
        let pin = pinned_producer_by_id("scip-typescript").unwrap();
        assert!(!delta_qualified_on(&pin, "unrecorded-test-target"));
    }

    /// One lookup serves every driver's record: the hash for the target, only when the harness
    /// passed.
    #[test]
    fn a_delta_mode_qualifies_a_driver_per_target() {
        let targets =
            std::collections::BTreeMap::from([("aarch64-apple-darwin".to_owned(), "b".repeat(64))]);
        let qualification = |result: &str| Qualification {
            harness_version: 1,
            recorded_on: "2026-12-05".into(),
            corpora: vec!["probe".into()],
            steps: 1,
            result: result.into(),
        };
        let hash = "b".repeat(64);
        assert_eq!(
            qualified_driver(&targets, &qualification("passed"), "aarch64-apple-darwin"),
            Some(hash.as_str())
        );
        assert_eq!(
            qualified_driver(
                &targets,
                &qualification("passed"),
                "x86_64-unknown-linux-gnu"
            ),
            None
        );
        assert_eq!(
            qualified_driver(&targets, &qualification("failed"), "aarch64-apple-darwin"),
            None
        );
    }

    /// A driver change ships only with a new harness record (#1547): scip-java's delta mode names
    /// the driver compiled into this build for every target it qualifies (#1558) and the pin's
    /// own launcher, with a passed qualification.
    #[test]
    fn the_scip_java_delta_mode_names_the_compiled_driver() {
        let pin = pinned_producer_by_id("scip-java").unwrap();
        let mode = java_delta_mode(&pin).expect("scip-java records a delta mode");
        assert!(!mode.driver_sha256.is_empty());
        for (target, sha) in &mode.driver_sha256 {
            assert_eq!(
                sha, JAVA_DRIVER_SHA256,
                "the resident Java driver changed: re-run tools/resident-java/harness.py on {target} and record its result"
            );
        }
        assert_eq!(mode.launcher_sha256, pin.executable_hash);
        assert_eq!(mode.qualification.result, "passed");
        assert_eq!(
            java_delta_qualified(&pin),
            mode.driver_sha256.contains_key(BUILD_TARGET)
        );
    }

    /// The harness qualified scip-java's delta mode on every release target (#1558, #1554): a
    /// build for one may submit deltas, and a build for a target the record does not name may
    /// not.
    #[test]
    fn scip_java_deltas_are_qualified_on_a_recorded_target_only() {
        let pin = pinned_producer_by_id("scip-java").unwrap();
        for target in RELEASE_TARGETS {
            assert!(delta_qualified_on(&pin, target), "{target}");
        }
        assert!(!delta_qualified_on(&pin, "unrecorded-test-target"));
    }

    /// A Linux target is qualified by its own checked-in harness record, never by the macOS run
    /// (#1554): the record passed on that target, for the driver the pin names there, with the
    /// harness version, corpora and step count the pin's one `qualification` states.
    #[test]
    fn a_linux_target_has_its_own_harness_record() {
        let pin = |name| pinned_producer_by_id(name).unwrap();
        let typescript = delta_mode(&pin("scip-typescript")).unwrap();
        let java = java_delta_mode(&pin("scip-java")).unwrap();
        let pyrefly = native_delta_mode_of(&pin("pyrefly")).unwrap();
        let pyrefly_record = format!(
            "tools/resident-pyrefly/qualification-pyrefly-driver-{}",
            &pyrefly.driver_source_sha256[..12]
        );
        for (record, drivers, qualification) in [
            (
                "tools/resident-ts/qualification-v3",
                &typescript.driver_sha256,
                &typescript.qualification,
            ),
            (
                "tools/resident-java/qualification-v1",
                &java.driver_sha256,
                &java.qualification,
            ),
            (
                &pyrefly_record,
                &pyrefly.driver_sha256,
                &pyrefly.qualification,
            ),
        ] {
            for target in &RELEASE_TARGETS[1..] {
                let path = format!("{record}-{target}.json");
                let text = std::fs::read_to_string(
                    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(&path),
                )
                .unwrap_or_else(|error| panic!("{path}: {error}"));
                let run: serde_json::Value = serde_json::from_str(&text).unwrap();
                // scip-java's harness lists each corpus's whole result; the others, its name.
                let corpora: Vec<&str> = run["corpora"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|corpus| corpus.as_str().or(corpus["name"].as_str()).unwrap())
                    .collect();
                assert_eq!(run["target"], *target, "{path}");
                assert_eq!(run["result"], "passed", "{path}");
                assert_eq!(run["driverSha256"], drivers[*target], "{path}");
                assert_eq!(
                    run["harnessVersion"], qualification.harness_version,
                    "{path}"
                );
                assert_eq!(corpora, qualification.corpora, "{path}");
                assert_eq!(run["steps"], qualification.steps, "{path}");
            }
        }
    }

    /// A native driver change ships only with a new harness record (#1419 A4, #1508 A4): a
    /// recorded delta mode names this checkout's driver sources and the pin's engine, with a
    /// passed qualification and a hash for each target it qualifies.
    #[test]
    fn a_native_delta_mode_names_the_checked_in_driver_sources() {
        for (name, _, source_sha256) in NATIVE_DRIVERS {
            let pin = pinned_producer_by_id(name).unwrap();
            let Some(mode) = native_delta_mode_of(&pin) else {
                // Not qualified: the producer's resident row is not used at all.
                assert!(!native_driver_qualified(&pin, &"0".repeat(64)), "{name}");
                continue;
            };
            assert_eq!(
                mode.driver_source_sha256, source_sha256,
                "drivers/{name} changed: release the driver, run its equality harness and record the result"
            );
            assert!(names_pin_version(&mode, &pin), "{}", mode.engine_version);
            assert_eq!(mode.qualification.result, "passed");
            assert!(!mode.driver_sha256.is_empty());
            for (target, sha) in &mode.driver_sha256 {
                assert!(hexhash(sha), "{target}");
            }
        }
    }

    /// Each native driver's record names its engine version under its own key, and nothing
    /// else is accepted.
    #[test]
    fn a_native_delta_mode_is_read_under_its_engine_key() {
        let record = |key: &str| {
            serde_json::json!({
                "driverSourceSha256": "a".repeat(64),
                "driverSha256": {"aarch64-apple-darwin": "b".repeat(64)},
                key: "1.6.0-dev.2",
                "qualification": {"harnessVersion": 1, "recordedOn": "2026-12-03",
                    "corpora": ["probe"], "steps": 3, "result": "passed"},
            })
        };
        let mode = native_delta_mode(record("pyreflyVersion"), "pyreflyVersion").unwrap();
        assert_eq!(mode.engine_version, "1.6.0-dev.2");
        assert_eq!(mode.driver_sha256["aarch64-apple-darwin"], "b".repeat(64));
        assert!(native_delta_mode(record("rustAnalyzerVersion"), "pyreflyVersion").is_none());
        let mut extra = record("pyreflyVersion");
        extra["typescriptVersion"] = "5".into();
        assert!(native_delta_mode(extra, "pyreflyVersion").is_none());
    }

    #[test]
    fn rust_analyzer_pin_selects_the_hash_of_each_target() {
        let profile: Hardware = serde_json::from_str(include_str!(
            "../docs/semantic-evidence/hardware/mac-mini-m5-pro-v1.json"
        ))
        .unwrap();
        let row = profile
            .semantic_producers
            .iter()
            .find(|p| p.name == "rust-analyzer")
            .unwrap();
        let hash = |target: &str| {
            reference_pin(row, &profile.profile_id, target)
                .unwrap()
                .executable_hash
        };
        // The reference host's table entry is its measured hash, which the checker pins by.
        assert_eq!(hash("aarch64-apple-darwin"), row.executable_hash);
        let linux = ["x86_64-unknown-linux-gnu", "aarch64-unknown-linux-gnu"].map(hash);
        assert!(linux.iter().all(|hash| hexhash(hash)));
        assert_ne!(linux[0], linux[1]);
        assert!(!linux.contains(&row.executable_hash));
        // A target with no entry names nothing in the table; resolution refuses it, and the
        // pin keeps the reference host's version and hash.
        let other = reference_pin(row, &profile.profile_id, "x86_64-apple-darwin").unwrap();
        assert_eq!(other.target_hash("x86_64-apple-darwin"), None);
        assert_eq!(other.version, row.version);
        assert_eq!(other.executable_hash, row.executable_hash);
        // The resident driver is pinned per target too (#1531, #1533): each release target's
        // own binary, each qualified by the full harness on that target (A4), so each target
        // selects its own driver hash and may submit deltas. A target no harness ran on selects
        // none and keeps `rust-analyzer scip` (#1558).
        let pin = pinned_producer_by_id("rust-analyzer").unwrap();
        let mode = native_delta_mode_of(&pin).expect("rust-analyzer records a delta mode");
        let driver = |target: &str| {
            qualified_driver(&mode.driver_sha256, &mode.qualification, target).map(str::to_owned)
        };
        let drivers = [
            "aarch64-apple-darwin",
            "x86_64-unknown-linux-gnu",
            "aarch64-unknown-linux-gnu",
        ]
        .map(|target| {
            assert!(delta_qualified_on(&pin, target), "{target}");
            driver(target).unwrap_or_else(|| panic!("no qualified driver for {target}"))
        });
        assert!(drivers.iter().all(|hash| hexhash(hash)));
        assert_ne!(drivers[0], drivers[1]);
        assert_ne!(drivers[0], drivers[2]);
        assert_ne!(drivers[1], drivers[2]);
        assert_eq!(driver("x86_64-apple-darwin"), None);
        assert!(!delta_qualified_on(&pin, "x86_64-apple-darwin"));
    }

    /// #1498: each target's pin carries the version its binary reports, as recorded from
    /// `rust-analyzer --version` on that target. The Linux binaries abbreviate the commit hash
    /// to seven characters.
    #[test]
    fn rust_analyzer_pin_selects_the_version_of_each_target() {
        let profile: Hardware = serde_json::from_str(include_str!(
            "../docs/semantic-evidence/hardware/mac-mini-m5-pro-v1.json"
        ))
        .unwrap();
        let row = profile
            .semantic_producers
            .iter()
            .find(|p| p.name == "rust-analyzer")
            .unwrap();
        let version = |target: &str| {
            reference_pin(row, &profile.profile_id, target)
                .unwrap()
                .version
        };
        // The reference host's entry is the entry's own version text.
        assert_eq!(version("aarch64-apple-darwin"), row.version);
        assert_eq!(
            version("aarch64-apple-darwin"),
            "1.99.1 (58cf8f9c 2026-10-13)"
        );
        for target in ["x86_64-unknown-linux-gnu", "aarch64-unknown-linux-gnu"] {
            assert_eq!(version(target), "1.99.1 (58cf8f9 2026-10-13)", "{target}");
        }
    }

    /// #1498: a descriptor written on Linux names the Linux binary and the text it reports, and
    /// the Linux target's pin admits it. The reference host's text is refused there, as the
    /// Linux text is on the reference host.
    #[test]
    fn a_linux_targets_version_is_admitted_under_its_pin() {
        let profile: Hardware = serde_json::from_str(include_str!(
            "../docs/semantic-evidence/hardware/mac-mini-m5-pro-v1.json"
        ))
        .unwrap();
        let row = profile
            .semantic_producers
            .iter()
            .find(|p| p.name == "rust-analyzer")
            .unwrap();
        let admit = |pinned: &PinnedProducer, declared: &DescriptorProducer| {
            same_identity(pinned, &profile.profile_id, declared)
                .and_then(|pinned| exact_version(pinned, declared))
        };
        let refused = |result: Result<PinnedProducer, ScipCaptureError>| match result {
            Err(ScipCaptureError::InvalidAdmission(detail)) => {
                assert_eq!(detail, "producer profile pin");
            }
            other => panic!("expected an admission error, got {other:?}"),
        };
        let mac = reference_pin(row, &profile.profile_id, "aarch64-apple-darwin").unwrap();
        for target in ["x86_64-unknown-linux-gnu", "aarch64-unknown-linux-gnu"] {
            let linux = reference_pin(row, &profile.profile_id, target).unwrap();
            let written = declared(&linux);
            assert_eq!(written.version, "1.99.1 (58cf8f9 2026-10-13)");
            assert_eq!(admit(&linux, &written).unwrap(), linux, "{target}");
            // Another version text under the Linux binary's hash is refused.
            let mut mismatched = written.clone();
            mismatched.version.clone_from(&mac.version);
            refused(admit(&linux, &mismatched));
            let mut mismatched = written.clone();
            mismatched.version = "1.99.1".into();
            refused(admit(&linux, &mismatched));
            // The Linux text under the reference host's pin is refused too.
            let mut crossed = declared(&mac);
            crossed.version.clone_from(&linux.version);
            refused(admit(&mac, &crossed));
        }
        assert_eq!(admit(&mac, &declared(&mac)).unwrap(), mac);
    }

    #[test]
    fn a_malformed_target_pin_drops_the_row() {
        let row = HardwareProducer {
            name: "rust-analyzer".into(),
            version: "1".into(),
            executable_hash: "a".repeat(64),
            target_pins: vec![HardwareTargetPin {
                target: "t".into(),
                executable_hash: "not hex".into(),
                version: "1".into(),
            }],
            position_encoding: Some("utf8".into()),
            install_method: None,
            delta_mode: None,
        };
        assert_eq!(reference_pin(&row, "p", "other"), None);
        // A target pin with no version text drops the row too (#1498).
        let mut row = row;
        row.target_pins[0].executable_hash = "b".repeat(64);
        assert!(reference_pin(&row, "p", "other").is_some());
        row.target_pins[0].version.clear();
        assert_eq!(reference_pin(&row, "p", "other"), None);
    }

    #[test]
    fn synthetic_and_reference_identities_cannot_be_crossed() {
        let synthetic = pinned_producer_by_id("trellis-synthetic-scip").unwrap();
        let reference = pinned_producer_by_id("rust-analyzer").unwrap();
        let pin = |origin: &str, profile: &str, producer: &DescriptorProducer| match pinned_producer(
            origin, profile, producer,
        ) {
            Err(ScipCaptureError::InvalidAdmission(detail)) => detail,
            other => panic!("expected an admission error, got {other:?}"),
        };
        assert_eq!(
            pin(
                "referenceProfile",
                &synthetic.profile_id,
                &declared(&synthetic)
            ),
            "producer not pinned"
        );
        assert_eq!(
            pin(
                "syntheticProfile",
                &reference.profile_id,
                &declared(&synthetic)
            ),
            "producer profile pin"
        );
        assert_eq!(
            pin(
                "syntheticProfile",
                &synthetic.profile_id,
                &declared(&reference)
            ),
            "producer profile pin"
        );
        let mut kind = declared(&synthetic);
        kind.identity_kind = IdentityKind::Executable;
        assert_eq!(
            pin("syntheticProfile", &synthetic.profile_id, &kind),
            "producer profile pin"
        );
        let mut kind = declared(&reference);
        kind.identity_kind = IdentityKind::GeneratorSource;
        assert_eq!(
            pin("referenceProfile", &reference.profile_id, &kind),
            "producer profile pin"
        );
        let mut languages = declared(&synthetic);
        languages.languages.reverse();
        assert_eq!(
            pin("syntheticProfile", &synthetic.profile_id, &languages),
            "producer profile pin"
        );
        assert_eq!(
            pin("localProfile", &reference.profile_id, &declared(&reference)),
            "producer profile pin"
        );
    }
}
