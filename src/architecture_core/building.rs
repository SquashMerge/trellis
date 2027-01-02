//! The typed `building` answer of an Architecture read, and which rules file the core a
//! read takes must have evaluated. A read in this layer returns it when the published core does
//! not answer it; the checkout's Architecture owner (`src/http/architecture.rs`) returns it when
//! a wait runs out, and re-exports these at their old paths.
use super::ArchitectureProgress;
use crate::model::IndexPin;

/// How long a `building` answer asks its caller to wait before it reads again.
pub(crate) const RETRY_AFTER_MS: u64 = 250;

/// The read arrived while its core is still being computed. Retryable, never partial.
#[derive(Clone, Debug)]
pub struct ArchitectureBuilding {
    pub pin: IndexPin,
    pub(crate) progress: Option<ArchitectureProgress>,
    /// The rules file the read needs its core to have evaluated, so the read can wait for
    /// that core after its read has ended (#1252).
    pub(crate) rules: WantedRules,
    /// #1376 part 2: the digest of the proposal being built over `pin`, when the read waits
    /// for a proposal's core rather than the revision's own.
    pub(crate) proposal: Option<String>,
    /// How many reads of the head and its rules had begun before the Explore read that found
    /// the core missing (#2182): only a later one proves that they are replaced. `None` when
    /// they are replaced already; other tools do not use it.
    pub(crate) since: Option<u64>,
    /// The import mappings of an Explore read that uses no rules part (#2182): any core built
    /// through them answers it.
    pub(crate) mappings: Option<Vec<crate::architecture_inputs::SpecifierMapping>>,
}

/// An owned [`CoreRules`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum WantedRules {
    Any,
    Exactly(Option<String>),
}
impl WantedRules {
    pub(crate) fn core_rules(&self) -> CoreRules<'_> {
        match self {
            Self::Any => CoreRules::Any,
            Self::Exactly(hash) => CoreRules::Exactly(hash.as_deref()),
        }
    }
}
impl From<CoreRules<'_>> for WantedRules {
    fn from(rules: CoreRules<'_>) -> Self {
        match rules {
            CoreRules::Any => Self::Any,
            CoreRules::Exactly(hash) => Self::Exactly(hash.map(str::to_owned)),
        }
    }
}
impl std::fmt::Display for ArchitectureBuilding {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "deadline_exceeded: ")?;
        f.write_str(&self.message())
    }
}
impl std::error::Error for ArchitectureBuilding {}
impl ArchitectureBuilding {
    pub(crate) fn message(&self) -> String {
        match self.progress {
            Some(progress) if progress.total > 0 => format!(
                "Architecture is being computed for this revision ({} {} of {}); retry shortly",
                progress.phase, progress.completed, progress.total
            ),
            _ => "Architecture is being computed for this revision; retry shortly".into(),
        }
    }
    /// The summary's `building` answer.
    pub(crate) fn payload(&self) -> serde_json::Value {
        serde_json::json!({
            "state": "building",
            "indexGeneration": self.pin.index_generation.to_string(),
            "indexRevision": self.pin.index_revision,
            "progress": self.progress,
            "retryAfterMs": RETRY_AFTER_MS,
        })
    }
}

/// Which rules file the core a read takes must have evaluated.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CoreRules<'a> {
    /// The read uses no rules part: a core of the pin under any rules file answers it.
    Any,
    /// Exactly this rules file, by content hash, or exactly none (#851): a core built with a
    /// rules file never answers a read of a checkout whose file was since removed, nor a core
    /// built without one a read of a file since added.
    Exactly(Option<&'a str>),
}
impl<'a> CoreRules<'a> {
    /// Whether a core built with the rules file `built` answers this read.
    pub(crate) fn admits(self, built: Option<&str>) -> bool {
        match self {
            Self::Any => true,
            Self::Exactly(wanted) => built == wanted,
        }
    }
    /// The rules file an older-revision request builds with.
    pub(crate) fn hash(self) -> Option<&'a str> {
        match self {
            Self::Any => None,
            Self::Exactly(hash) => hash,
        }
    }
}
