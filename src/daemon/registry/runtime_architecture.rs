//! The checkout runtime's metrics, rules-edit and Architecture reads, and the wait for the
//! Architecture owner that precedes them.
use super::{CheckoutEvidence, CheckoutRuntime, MetricsResponseHooks};
use crate::http;
use crate::model::IndexPin;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// #1459: the context of a rules diff's failure that comes from its base worktree's rules
/// file, so the reply can say which worktree's file it is.
#[derive(Debug)]
pub struct BaseRulesSide;
impl std::fmt::Display for BaseRulesSide {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("base workspace")
    }
}

/// How an Architecture read that waits for the owner depends on the rules file.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ArchitectureRules {
    Unused,
    /// It needs this file's rule rows.
    Evaluated,
    /// It needs this file's rule rows when there is a file: each file's app (#837, #851).
    IfPresent,
    /// A summary: it needs them only if the file has layers.
    Layers,
}

/// What one Architecture read uses from a core.
#[derive(Clone, Copy)]
struct CoreNeeds {
    /// The core must have evaluated the read's rules file.
    rules: bool,
    /// A core computed for this read alone also measures metrics.
    metrics: bool,
    /// An older retained pin is computed on the request.
    compute_older_pin: bool,
}

fn passive_apps(answer: anyhow::Result<serde_json::Value>) -> anyhow::Result<serde_json::Value> {
    let state = |state: &str| serde_json::json!({"state": state, "items": [], "noApp": null});
    match answer {
        Ok(apps) => Ok(apps),
        // Building's message also starts with deadline_exceeded.
        Err(error)
            if error
                .downcast_ref::<http::architecture::ArchitectureBuilding>()
                .is_some() =>
        {
            Ok(state("building"))
        }
        Err(error)
            if crate::store::cli_read_retryable_contention(&error)
                || error.to_string().starts_with("deadline_exceeded") =>
        {
            Err(error)
        }
        Err(error) if crate::rules::diagnostic(&error).is_some() => Ok(state("invalidRules")),
        Err(_) => Ok(state("unavailable")),
    }
}

impl CheckoutRuntime {
    /// Bind one captured configuration to this admission's already published head core.
    /// Missing or mismatched publication is retryable; this path never submits core work.
    pub fn explore_architecture_context(
        &self,
        response: &CheckoutEvidence,
        configuration: super::ArchitectureConfiguration,
        check: &mut (impl FnMut() -> anyhow::Result<()> + Send),
    ) -> anyhow::Result<super::ArchitectureContext> {
        check()?;
        let pin = response.selected_pin(None)?;
        anyhow::ensure!(
            pin == configuration.pin(),
            "store_unavailable: architecture admission mismatch"
        );
        let descriptor = configuration.descriptor();
        let hash = descriptor
            .as_ref()
            .and_then(|descriptor| descriptor["contentHash"].as_str());
        let core = self.resources()?.scheduler.architecture_published(
            pin,
            crate::http::architecture::CoreRules::Exactly(hash),
            check,
        )?;
        super::ArchitectureContext::from_published(configuration, core, check)
    }

    /// #1783: the outbound references of `files` for a directory's structure view, from the
    /// admission's published core. They read no rules, so any core that resolves through this
    /// capture's import mappings answers, as it answers `trellis_references` grouped by
    /// directory; a missing or invalid rules file maps nothing. Never submits core work.
    pub(crate) fn explore_directory_references(
        &self,
        response: &CheckoutEvidence,
        configuration: &super::ArchitectureConfiguration,
        files: &std::collections::BTreeSet<String>,
        check: &mut (impl FnMut() -> anyhow::Result<()> + Send),
    ) -> anyhow::Result<serde_json::Value> {
        check()?;
        let pin = response.selected_pin(None)?;
        anyhow::ensure!(
            pin == configuration.pin(),
            "store_unavailable: architecture admission mismatch"
        );
        let config = configuration.config();
        let core = self.resources()?.scheduler.architecture_published_mapped(
            pin,
            config.map_or(&[][..], crate::rules::Config::specifiers),
            crate::http::architecture::CoreRules::Exactly(
                config.map(|config| config.content_hash.as_str()),
            ),
            check,
        )?;
        crate::architecture_read::structure_references(&core, response, configuration, files, check)
    }

    /// Explore's released-attempt retry wait. The ordinary Architecture wait may ask
    /// the owner for a core; a published-only composite must use this signal-only path.
    pub fn explore_architecture_still_building(
        &self,
        building: &crate::http::architecture::ArchitectureBuilding,
        wait: Duration,
        check: &mut (impl FnMut() -> anyhow::Result<()> + Send),
    ) -> Option<crate::http::architecture::ArchitectureBuilding> {
        self.resources()
            .ok()?
            .scheduler
            .architecture_published_still_building(building, wait, check)
    }

    /// Explore has already resolved membership at this admission. Reuse measured rows
    /// when published, without requesting a core or changing the selected population.
    pub(crate) fn explore_ranked_metrics(
        &self,
        response: &CheckoutEvidence,
        context: Option<&super::ArchitectureContext>,
        metric: crate::metrics_ranked::RankedMetric,
        documents: &std::collections::BTreeSet<crate::native_records::DocumentKey>,
        check: &mut (impl FnMut() -> anyhow::Result<()> + Send),
    ) -> anyhow::Result<crate::metrics_ranked::ScopedRankedMetrics> {
        let pin = response.selected_pin(None)?;
        let core = if context.is_none() {
            self.resources()?
                .scheduler
                .architecture_core_if_available(pin, Duration::ZERO, check)
        } else {
            None
        };
        let prepared = context
            .and_then(super::ArchitectureContext::prepared_metrics)
            .or_else(|| {
                core.as_ref().and_then(|core| {
                    core.metrics_if_computed().map(|documents| {
                        crate::metrics_read::PreparedMetrics {
                            pin: core.pin,
                            documents,
                        }
                    })
                })
            });
        response.ranked_metrics_in(metric, documents, prepared, check)
    }

    /// Shared admitted projection for the daemon and MCP adapters. App membership is
    /// evaluated at the selected pin, using one capture of the live rules file.
    pub fn ranked_metrics_read(
        &self,
        response: &CheckoutEvidence,
        options: &crate::metrics_ranked::RankedMetricsOptions,
        check: &mut (impl FnMut() -> anyhow::Result<()> + Send),
    ) -> anyhow::Result<crate::metrics_ranked::RankedMetricsPayload> {
        options.validate()?;
        check()?;
        let pin = response.selected_pin(options.pin)?;
        let mut selected = options.clone();
        selected.pin = Some(pin);
        let resources = self.resources()?;
        let mut files = None;
        let core = if let Some(app) = &options.app {
            let assignment = (|| {
                let config = response.rules_bundle_at(Some(pin))?;
                let core = self.architecture_core_for_read(
                    response,
                    pin,
                    config.as_ref(),
                    CoreNeeds {
                        rules: true,
                        metrics: false,
                        compute_older_pin: true,
                    },
                    check,
                )?;
                let (assignment, whole) = crate::store::EvidenceResponse::app_assignment_at(
                    config.as_ref(),
                    &core,
                    check,
                )?;
                let named = assignment.named(app)?;
                let files =
                    crate::store::EvidenceResponse::app_files(&assignment, &whole, &named, check)?;
                Ok::<_, anyhow::Error>((core, files))
            })()
            .map_err(|error| {
                if crate::rules::diagnostic(&error).is_some() {
                    anyhow::anyhow!("invalid_rules")
                } else {
                    error
                }
            })?;
            files = Some(assignment.1);
            Some(assignment.0)
        } else {
            resources
                .scheduler
                .architecture_core_if_available(pin, Duration::ZERO, check)
        };
        let prepared = core.as_ref().and_then(|core| {
            core.metrics_if_computed()
                .map(|documents| crate::metrics_read::PreparedMetrics {
                    pin: core.pin,
                    documents,
                })
        });
        response.ranked_metrics_at_prepared(&selected, files.as_ref(), prepared, check)
    }

    /// A CLI wait happens before admission; MCP uses `architecture_still_building` after
    /// dropping a read that found the owner building.
    pub fn await_ranked_metrics(
        &self,
        options: &crate::metrics_ranked::RankedMetricsOptions,
        wait: Duration,
        check: &mut (impl FnMut() -> anyhow::Result<()> + Send),
    ) {
        if options.validate().is_ok() && options.app.is_some() {
            self.await_architecture(
                options.pin,
                ArchitectureRules::IfPresent,
                false,
                Instant::now() + wait,
                check,
            );
        }
    }

    pub fn ranked_metrics_response(
        &self,
        options: &crate::metrics_ranked::RankedMetricsOptions,
        check: &mut (impl FnMut() -> anyhow::Result<()> + Send),
        hooks: MetricsResponseHooks<'_>,
        max_bytes: usize,
    ) -> anyhow::Result<(Vec<u8>, bool)> {
        self.projected_response(check, hooks, max_bytes, |response, check| {
            self.ranked_metrics_read(response, options, &mut || check())
        })
    }

    pub fn metrics_response(
        &self,
        options: &crate::metrics_read::MetricsOptions,
        check: &mut (impl FnMut() -> anyhow::Result<()> + Send),
        hooks: MetricsResponseHooks<'_>,
        max_bytes: usize,
    ) -> anyhow::Result<(Vec<u8>, bool)> {
        // A running build makes these rows anyway; a narrow read does not wait for it.
        if matches!(options.scope.as_str(), "revision" | "directory") {
            self.await_architecture_metrics(options.pin, check);
        }
        self.projected_response(check, hooks, max_bytes, |response, check| {
            options.validate()?;
            let pin = response.selected_pin(options.pin)?;
            let core = self.resources()?.scheduler.architecture_core_if_available(
                pin,
                Duration::ZERO,
                &mut || Ok(()),
            );
            let prepared = core.as_ref().and_then(|core| {
                core.metrics_if_computed()
                    .map(|documents| crate::metrics_read::PreparedMetrics {
                        pin: core.pin,
                        documents,
                    })
            });
            response.metrics_at_prepared(options, prepared, &mut || check())
        })
    }

    pub(crate) fn rules_edit_response(
        &self,
        request: &crate::rules_edit::Request,
        apply: bool,
        check: &mut (impl FnMut() -> anyhow::Result<()> + Send),
        max_bytes: usize,
        before_commit: &mut impl FnMut(),
    ) -> anyhow::Result<(Vec<u8>, bool, Option<&'static str>)> {
        request.validate(apply)?;
        // The blocking request owns this lock, never the registry or an actor.
        let _owner = self
            .rules_edit_owner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        check()?;
        let resources = self.resources()?;
        let root = Path::new(resources.store.workspace_root());
        resources.store.verify_root()?;
        let (response, catching_up) = self.evidence_response()?;
        let prepared = (|| {
            // #1569: the nested apps of the revision the edit is validated at.
            let base = crate::rules_edit::load_base(root, &request.base_hash, || {
                response.cargo_manifests_at(Some(request.pin()?), &mut || Ok(()))
            })?;
            let proposal = crate::rules_edit::propose(&base.config, request, check)?;
            Ok::<_, anyhow::Error>((base, proposal))
        })();
        let (base, proposal) = match prepared {
            Ok(prepared) => prepared,
            Err(error) => {
                if let Some(diagnostic) = crate::rules::diagnostic(&error) {
                    crate::metrics::serialize_checked(
                        &serde_json::json!({"error":diagnostic}),
                        max_bytes,
                        check,
                    )?;
                }
                check()?;
                response.finish(())?;
                return Err(error);
            }
        };
        let pin = request.pin()?;
        if let Err(error) =
            response.validate_rules_edit(pin, &base.config, &proposal.config, request, check)
        {
            if let Some(diagnostic) = crate::rules::diagnostic(&error) {
                crate::metrics::serialize_checked(
                    &serde_json::json!({"error":diagnostic}),
                    max_bytes,
                    check,
                )?;
            }
            check()?;
            response.finish(())?;
            return Err(error);
        }
        let preview = serde_json::json!({"payload":proposal.preview(pin, &request.base_hash),"catchingUp":catching_up});
        let preview_bytes = crate::metrics::serialize_checked(&preview, max_bytes, check)?;
        response.finish(())?;
        if !apply {
            return Ok((preview_bytes, catching_up, None));
        }
        anyhow::ensure!(
            request.proposed_hash.as_deref() == Some(proposal.config.content_hash.as_str()),
            "rules_conflict: proposed bytes changed; preview again"
        );
        let mut committed = serde_json::json!({"payload":{"indexGeneration":pin.index_generation.to_string(),"indexRevision":pin.index_revision,"rulesFile":crate::rules::descriptor(&proposal.config),"mutationOutcome":"committed"},"catchingUp":catching_up});
        // Bound both possible post-rename replies before touching the file.
        let committed_bytes = crate::metrics::serialize_checked(&committed, max_bytes, check)?;
        committed["payload"]["mutationOutcome"] = serde_json::json!("durability_uncertain");
        let uncertain_bytes = crate::metrics::serialize_checked(&committed, max_bytes, check)?;
        let outcome = crate::rules_edit::commit(root, &base, &proposal.config, || {
            before_commit();
            check()?;
            resources.store.verify_root()?;
            response.finish(())
        })?;
        // The next summary needs this file's core: start it now.
        resources.scheduler.architecture_hint();
        let bytes = if outcome == "committed" {
            committed_bytes
        } else {
            uncertain_bytes
        };
        Ok((bytes, catching_up, Some(outcome)))
    }

    pub fn architecture_response(
        &self,
        options: &crate::metrics_read::MetricsOptions,
        check: &mut (impl FnMut() -> anyhow::Result<()> + Send),
        hooks: MetricsResponseHooks<'_>,
        max_bytes: usize,
    ) -> anyhow::Result<(Vec<u8>, bool)> {
        if options.validate().is_ok() {
            let wait = self.resources()?.scheduler.architecture_browser_wait();
            let cutoff = Instant::now() + wait;
            self.await_architecture(options.pin, ArchitectureRules::Layers, true, cutoff, check);
        }
        self.projected_response(check, hooks, max_bytes, |response, check| {
            options.validate()?;
            check()?;
            let config = response.rules_bundle_at(options.pin)?;
            use crate::architecture_core::ArchitectureSummary;
            let view = response.architecture_view_head(options, config.as_ref())?;
            let pin = match &view {
                crate::architecture_core::ArchitectureView::Ready { pin, .. } => *pin,
                crate::architecture_core::ArchitectureView::Done(payload) => {
                    return Ok(ArchitectureSummary(Arc::new(payload.clone())));
                }
            };
            let config = config.as_ref().expect("ready config");
            let mut check = || check();
            let core = self.architecture_core_for_read(
                response,
                pin,
                Some(config),
                CoreNeeds {
                    rules: true,
                    metrics: true,
                    compute_older_pin: false,
                },
                &mut check,
            )?;
            response
                .architecture_view_at(options, view, config, &core, &mut check)
                .map(ArchitectureSummary)
        })
    }

    /// Wait for the owner before admitting a read. Waiting inside one would hold SQLite's
    /// shared lock against the publication and the other readers. The read that follows
    /// decides what to answer, so this needs no outcome and reports no failure. The wait ends
    /// at `cutoff`, which the read's preparation here counts against (#1375).
    fn await_architecture(
        &self,
        pin: Option<IndexPin>,
        rules: ArchitectureRules,
        older: bool,
        cutoff: Instant,
        check: &mut (impl FnMut() -> anyhow::Result<()> + Send),
    ) {
        let Ok(resources) = self.resources() else {
            return;
        };
        let target = (|| {
            let (response, _) = self.evidence_response()?;
            let pin = response.selected_pin(pin)?;
            let current = pin == response.selected_pin(None)?;
            let config = if rules == ArchitectureRules::Unused {
                None
            } else {
                response.rules_bundle_at(Some(pin))?
            };
            response.finish((pin, current, config))
        })();
        let Ok((pin, current, config)) = target else {
            return;
        };
        // An MCP or CLI read of an older revision computes it, in its admitted read.
        if !current && !older {
            return;
        }
        // A read of rules there are none of fails at once. So does a summary without layers.
        if matches!(
            rules,
            ArchitectureRules::Evaluated | ArchitectureRules::Layers
        ) && config.is_none()
            || rules == ArchitectureRules::Layers
                && config
                    .as_ref()
                    .is_some_and(|config| crate::rules::view_layers(config).is_empty())
        {
            return;
        }
        // A read that evaluates rules waits for a core of exactly the current file, or of no
        // file once it is removed (#851).
        let hash = config.as_ref().map(|config| config.content_hash.as_str());
        let rules = if rules == ArchitectureRules::Unused {
            crate::http::architecture::CoreRules::Any
        } else {
            crate::http::architecture::CoreRules::Exactly(hash)
        };
        if !current {
            resources.scheduler.architecture_request_older(pin, rules);
        }
        let wait = cutoff.saturating_duration_since(Instant::now());
        resources
            .scheduler
            .architecture_wait(pin, rules, wait, check);
    }

    fn await_architecture_metrics(
        &self,
        pin: Option<IndexPin>,
        check: &mut (impl FnMut() -> anyhow::Result<()> + Send),
    ) {
        let Ok(resources) = self.resources() else {
            return;
        };
        let target = (|| {
            let (response, _) = self.evidence_response()?;
            let pin = response.selected_pin(pin)?;
            response.finish(pin)
        })();
        if let Ok(pin) = target {
            resources.scheduler.architecture_core_if_available(
                pin,
                crate::http::architecture::METRICS_WAIT,
                check,
            );
        }
    }

    /// Before a CLI architecture read: wait at most `wait` for the owner. An MCP read waits
    /// after its admitted read found the core building (#1252).
    ///
    /// The whole wait ends `wait` from now: a diff's base and head waits, and the preparation of
    /// each, draw from that one cutoff, so together they never take longer (#1375).
    pub fn await_architecture_tool(
        &self,
        kind: &str,
        arguments: &serde_json::Value,
        wait: Duration,
        check: &mut (impl FnMut() -> anyhow::Result<()> + Send),
    ) {
        let cutoff = Instant::now() + wait;
        if let Ok(parsed) = crate::store::EvidenceResponse::architecture_arguments(kind, arguments)
        {
            // #1373: a diff waits for its base, an older retained revision the owner builds,
            // then for the revision it compares the base with.
            if let Some(base) = parsed.base {
                self.await_architecture(
                    Some(base),
                    ArchitectureRules::Evaluated,
                    true,
                    cutoff,
                    check,
                );
            }
            let rules = if matches!(kind, "check" | "explain" | "diff") {
                ArchitectureRules::Evaluated
            } else if parsed.apps() {
                ArchitectureRules::IfPresent
            } else {
                ArchitectureRules::Unused
            };
            // A scoped read waits like any other: it does not repeat the owner's build (#798).
            self.await_architecture(parsed.pin(), rules, false, cutoff, check);
        }
    }

    /// #1252: after an MCP read found its core building and ended, wait at most `wait` for the
    /// owner outside any read. `None` when the read should be admitted again.
    pub(crate) fn architecture_still_building(
        &self,
        building: &crate::http::architecture::ArchitectureBuilding,
        wait: Duration,
        check: &mut (impl FnMut() -> anyhow::Result<()> + Send),
    ) -> Option<crate::http::architecture::ArchitectureBuilding> {
        let scheduler = self.resources().ok()?.scheduler.clone();
        scheduler.architecture_still_building(building, wait, check)
    }

    /// #1376 part 2: after a CLI read found its proposal building and ended, wait at most
    /// `wait` on the owner's signal, holding no read, before the read is admitted again.
    pub fn await_architecture_proposal(
        &self,
        error: &anyhow::Error,
        wait: Duration,
        check: &mut (impl FnMut() -> anyhow::Result<()> + Send),
    ) {
        if let Some(building) = error
            .downcast_ref::<crate::http::architecture::ArchitectureBuilding>()
            .filter(|building| building.proposal.is_some())
        {
            let _ = self.architecture_still_building(building, wait, check);
        }
    }

    /// One read's core. The owner computes the head's once, and an admitted read does not
    /// wait for it. An older retained pin keeps the page's reads with the owner too, which
    /// builds it after the head; a tool read computes it, which is rare.
    fn architecture_core_for_read(
        &self,
        response: &CheckoutEvidence,
        pin: IndexPin,
        config: Option<&crate::rules::Config>,
        needs: CoreNeeds,
        check: &mut (impl FnMut() -> anyhow::Result<()> + Send),
    ) -> anyhow::Result<Arc<crate::architecture_core::ArchitectureCore>> {
        // #851: a read that needs the rules needs exactly the current file's, or a core built
        // without one when there is none; a core built under a removed file never answers it.
        let rules = if needs.rules {
            crate::http::architecture::CoreRules::Exactly(
                config.map(|config| config.content_hash.as_str()),
            )
        } else {
            crate::http::architecture::CoreRules::Any
        };
        // #1131: any other read still resolves references through the current file's specifier
        // mappings, none when it is missing or does not load. It takes a core of another file
        // whose mappings are the same; otherwise the current file's core, or one of none.
        let resources = self.resources()?;
        // #1569: lenient per file, so a nested file that does not load keeps the root file's
        // mappings, as the owner keeps them.
        let current = (!needs.rules).then(|| match response.rules_lenient_at(Some(pin)) {
            Some(config) => (
                Some(config.content_hash.clone()),
                config.specifiers().to_vec(),
            ),
            None => (None, Vec::new()),
        });
        let fits = |core: &crate::architecture_core::ArchitectureCore| {
            current
                .as_ref()
                .is_none_or(|(_, mappings)| core.specifiers() == mappings.as_slice())
        };
        let exact = match &current {
            Some((hash, _)) => crate::http::architecture::CoreRules::Exactly(hash.as_deref()),
            None => rules,
        };
        let scheduler = resources.scheduler.clone();
        if pin == response.selected_pin(None)? {
            // An outcome, a kept failure included, built through other mappings never answers
            // this read; the owner's lookup excludes it under its own lock.
            return match &current {
                Some((_, mappings)) => {
                    scheduler.architecture_core_mapped(pin, mappings, exact, Duration::ZERO, check)
                }
                None => scheduler.architecture_core(pin, rules, Duration::ZERO, check),
            };
        }
        if let Some(core) =
            scheduler.architecture_core_if_available(pin, Duration::ZERO, &mut || Ok(()))
            && rules.admits(core.rules_hash())
            && fits(&core)
        {
            return Ok(core);
        }
        if !needs.compute_older_pin {
            scheduler.architecture_request_older(pin, exact);
            return scheduler.architecture_core(pin, exact, Duration::ZERO, check);
        }
        response
            .architecture_core_at(pin, config, needs.metrics, check, &|_| {})
            .map(Arc::new)
    }

    /// #851: the files of the apps `app` names, by name or manifest path, as an unfiltered
    /// `trellis_rules_check` assigns them, for a find, search or call graph read at the
    /// admitted head. The head's core is the owner's; a read that finds it building fails
    /// [`crate::http::architecture::ArchitectureBuilding`], which the caller waits out.
    pub fn mcp_app_files(
        &self,
        response: &CheckoutEvidence,
        app: &str,
        check: &mut (impl FnMut() -> anyhow::Result<()> + Send),
    ) -> anyhow::Result<std::collections::BTreeSet<String>> {
        let (config, core) = self.app_core(response, false, check)?;
        let (assignment, part) =
            crate::store::EvidenceResponse::app_assignment_at(config.as_ref(), &core, check)?;
        let named = assignment.named(app)?;
        crate::store::EvidenceResponse::app_files(&assignment, &part, &named, check)
    }

    /// #851: `trellis_workspace_describe`'s `apps`, from the head's core if the owner has
    /// published it, without waiting or asking for one: `ready` with the effective inventory,
    /// `building` until the owner (which builds every head, #798) has it for the current rules
    /// file, `invalidRules` when the rules file is rejected, and `unavailable` otherwise.
    pub fn mcp_describe_apps(
        &self,
        response: &CheckoutEvidence,
        check: &mut (impl FnMut() -> anyhow::Result<()> + Send),
    ) -> anyhow::Result<serde_json::Value> {
        let answer = self
            .app_core(response, true, check)
            .and_then(|(config, core)| {
                let (assignment, part) = crate::store::EvidenceResponse::app_assignment_at(
                    config.as_ref(),
                    &core,
                    check,
                )?;
                crate::store::EvidenceResponse::app_inventory(&assignment, &part, check)
            });
        passive_apps(answer)
    }

    /// Passive workspace inventory from an already captured rules file. No second
    /// configuration load, owner request or wait is allowed on the composite read.
    pub fn explore_workspace_apps(
        &self,
        response: &CheckoutEvidence,
        configuration: &super::ArchitectureConfiguration,
        check: &mut (impl FnMut() -> anyhow::Result<()> + Send),
    ) -> anyhow::Result<serde_json::Value> {
        let answer = (|| {
            check()?;
            let pin = response.selected_pin(None)?;
            anyhow::ensure!(
                pin == configuration.pin(),
                "store_unavailable: architecture admission mismatch"
            );
            let config = configuration.config();
            let core = self.passive_app_core(pin, config, check)?;
            let (assignment, part) =
                crate::store::EvidenceResponse::app_assignment_at(config, &core, check)?;
            crate::store::EvidenceResponse::app_inventory(&assignment, &part, check)
        })();
        passive_apps(answer)
    }

    fn passive_app_core(
        &self,
        pin: IndexPin,
        config: Option<&crate::rules::Config>,
        check: &mut (impl FnMut() -> anyhow::Result<()> + Send),
    ) -> anyhow::Result<Arc<crate::architecture_core::ArchitectureCore>> {
        check()?;
        let hash = config.map(|config| config.content_hash.as_str());
        let core = self
            .resources()?
            .scheduler
            .architecture_core_if_available(pin, Duration::ZERO, check)
            .filter(|core| http::architecture::CoreRules::Exactly(hash).admits(core.rules_hash()));
        core.ok_or_else(|| {
            http::architecture::ArchitectureBuilding {
                pin,
                progress: None,
                rules: http::architecture::CoreRules::Exactly(hash).into(),
                proposal: None,
            }
            .into()
        })
    }

    /// The head's core and the rules file it evaluated, for each file's app (#851). A
    /// `passive` read only takes a published core; it never asks the owner for one.
    fn app_core(
        &self,
        response: &CheckoutEvidence,
        passive: bool,
        check: &mut (impl FnMut() -> anyhow::Result<()> + Send),
    ) -> anyhow::Result<(
        Option<crate::rules::Config>,
        Arc<crate::architecture_core::ArchitectureCore>,
    )> {
        let parsed =
            crate::store::EvidenceResponse::architecture_arguments("apps", &serde_json::json!({}))?;
        let config = response.architecture_config("apps", &parsed)?;
        let pin = response.selected_pin(None)?;
        if passive {
            let core = self.passive_app_core(pin, config.as_ref(), check)?;
            return Ok((config, core));
        }
        let core = self.architecture_core_for_read(
            response,
            pin,
            config.as_ref(),
            CoreNeeds {
                rules: true,
                metrics: false,
                compute_older_pin: false,
            },
            check,
        )?;
        Ok((config, core))
    }

    /// #853: reads a Sequence view's client calls against the HTTP interfaces of the view's
    /// revision, from the core the owner published for it under the current rules file. It
    /// never waits for or asks the owner for a core: without one the view says `notMeasured`.
    pub fn sequence_interfaces(
        &self,
        response: &CheckoutEvidence,
        view: &mut crate::behavior::SequenceView,
        visible_bound: bool,
    ) -> anyhow::Result<()> {
        let mut check = || Ok(());
        if crate::sequence_hops::call_ids(&view.steps).is_empty() {
            return Ok(());
        }
        let parsed =
            crate::store::EvidenceResponse::architecture_arguments("apps", &serde_json::json!({}))?;
        let config = match response.architecture_config("apps", &parsed) {
            Ok(config) => config,
            Err(error) if crate::store::cli_read_retryable_contention(&error) => return Err(error),
            Err(_) => {
                return response.annotate_sequence_interfaces(
                    view,
                    crate::sequence_hops::InterfaceEvidence::Unavailable,
                    visible_bound,
                    &mut check,
                );
            }
        };
        let rules = http::architecture::CoreRules::Exactly(
            config.as_ref().map(|config| config.content_hash.as_str()),
        );
        let core = self
            .resources()?
            .scheduler
            .architecture_core_if_available(view.revision, Duration::ZERO, &mut check)
            .filter(|core| rules.admits(core.rules_hash()));
        let evidence = match &core {
            Some(core) => crate::sequence_hops::InterfaceEvidence::Core {
                config: config.as_ref(),
                core,
            },
            None => crate::sequence_hops::InterfaceEvidence::NotMeasured,
        };
        response.annotate_sequence_interfaces(view, evidence, visible_bound, &mut check)
    }

    /// An MCP or CLI architecture operation in this admitted read.
    pub fn architecture_tool(
        &self,
        response: &CheckoutEvidence,
        kind: &str,
        arguments: &serde_json::Value,
        check: &mut (impl FnMut() -> anyhow::Result<()> + Send),
    ) -> anyhow::Result<serde_json::Value> {
        // #1376: `rules for` reads the rules file and the head's stored roles; no core.
        if kind == "for" {
            return response.rules_for(arguments, check);
        }
        let parsed = crate::store::EvidenceResponse::architecture_arguments(kind, arguments)?;
        check()?;
        let config = response.architecture_config(kind, &parsed)?;
        let pin = response.selected_pin(parsed.pin())?;
        if let Some(base) = parsed.base {
            return self.rules_diff_tool(response, &parsed, config.as_ref(), base, pin, check);
        }
        if kind == "diff" && arguments.get("baseWorkspace").is_none() {
            return self.rules_proposal_tool(response, &parsed, arguments, config.as_ref(), check);
        }
        // #1459: a diff whose base is another worktree is `rules_diff_across`.
        anyhow::ensure!(kind != "diff", "invalid_request: base");
        let needs = CoreNeeds {
            // #837: app groups evaluate the rules as check does.
            rules: matches!(kind, "check" | "explain") || parsed.apps(),
            metrics: false,
            compute_older_pin: true,
        };
        let answer = self
            .architecture_core_for_read(response, pin, config.as_ref(), needs, check)
            .and_then(|core| {
                response.architecture_response_at(
                    kind,
                    arguments,
                    &parsed,
                    config.as_ref(),
                    &core,
                    check,
                )
            });
        match answer {
            // The revision is over a whole-revision budget, and a narrow read need not be: it
            // computes its own scope within its deadline. A read that finds the owner still
            // building answers `building` instead of repeating the build's work (#798).
            Err(error) if parsed.scoped() && error.to_string().starts_with("bounded_work") => {
                response.architecture_response_scoped(
                    kind,
                    arguments,
                    &parsed,
                    config.as_ref(),
                    check,
                )
            }
            answer => answer,
        }
    }

    /// #1373: the rules diff between `base` and `head`. The base is an older retained revision
    /// in the usual case, so the owner builds it, as for a page, and keeps it beside the head's
    /// core; the read answers `building` until then. A released base fails as any stale pin.
    fn rules_diff_tool(
        &self,
        response: &CheckoutEvidence,
        parsed: &crate::architecture_core::ArchitectureArguments,
        config: Option<&crate::rules::Config>,
        base: IndexPin,
        head: IndexPin,
        check: &mut (impl FnMut() -> anyhow::Result<()> + Send),
    ) -> anyhow::Result<serde_json::Value> {
        let config = config.ok_or_else(|| anyhow::anyhow!("rules_not_found"))?;
        let base = response.selected_pin(Some(base))?;
        // #1569: the base's nested apps are its own revision's.
        let base_config = response
            .rules_bundle_at(Some(base))?
            .ok_or_else(|| anyhow::anyhow!("rules_not_found"))?;
        let core = |pin, config, compute_older_pin, check: &mut _| {
            self.architecture_core_for_read(
                response,
                pin,
                Some(config),
                CoreNeeds {
                    rules: true,
                    metrics: false,
                    compute_older_pin,
                },
                check,
            )
        };
        let base_core = core(base, &base_config, false, &mut *check)?;
        let head_core = core(head, config, true, &mut *check)?;
        let mut payload = response.rules_diff_at(
            parsed,
            (&base_config, config),
            &base_core,
            &head_core,
            check,
        )?;
        crate::mcp::architecture::retain_valid_next_calls(&mut payload);
        Ok(payload)
    }

    /// #1375 part 3: the rules diff from a hook turn's `borrowed` start result to the admitted
    /// head. The base is the result itself, which needs no index read, so its revision need not
    /// be retained: `arguments`' `base` is not selected. A result of another rules file than
    /// the current one never answers: the diff is then the pin route's, `architecture_tool`.
    /// The caller compares the admitted head's index generation with the result's first: the
    /// base is never selected, so nothing here refuses a replaced generation.
    pub(crate) fn rules_diff_borrowed(
        &self,
        response: &CheckoutEvidence,
        arguments: &serde_json::Value,
        borrowed: &crate::architecture_core::ArchitectureCore,
        check: &mut (impl FnMut() -> anyhow::Result<()> + Send),
    ) -> anyhow::Result<serde_json::Value> {
        let parsed = crate::store::EvidenceResponse::architecture_arguments("diff", arguments)?;
        check()?;
        let config = response
            .architecture_config("diff", &parsed)?
            .ok_or_else(|| anyhow::anyhow!("rules_not_found"))?;
        if parsed.base != Some(borrowed.pin)
            || borrowed.rules_hash() != Some(config.content_hash.as_str())
        {
            return self.architecture_tool(response, "diff", arguments, check);
        }
        let head = response.selected_pin(parsed.pin())?;
        let head_core = self.architecture_core_for_read(
            response,
            head,
            Some(&config),
            CoreNeeds {
                rules: true,
                metrics: false,
                compute_older_pin: true,
            },
            check,
        )?;
        // The borrowed result was evaluated under the head's bundle: its hash is this one.
        let mut payload =
            response.rules_diff_at(&parsed, (&config, &config), borrowed, &head_core, check)?;
        crate::mcp::architecture::retain_valid_next_calls(&mut payload);
        Ok(payload)
    }

    /// #1376 part 2: the rules diff of a proposed change, a git-format `patch` over the
    /// admitted head. The head is the base: an `expectedBasis` of any other revision is a
    /// `revision_conflict`. A patched `.trellis/rules.toml` is applied to the live file and
    /// parsed here, so its conflict or located error answers at once. The proposal's core is
    /// the owner's, from its one proposal slot: until it is built the read answers `building`,
    /// and the retry, or a later page, reads the same outcome. Nothing is written.
    fn rules_proposal_tool(
        &self,
        response: &CheckoutEvidence,
        parsed: &crate::architecture_core::ArchitectureArguments,
        arguments: &serde_json::Value,
        config: Option<&crate::rules::Config>,
        check: &mut (impl FnMut() -> anyhow::Result<()> + Send),
    ) -> anyhow::Result<serde_json::Value> {
        let text = crate::rules::patch_argument(arguments)?;
        // The CLI's bound; the MCP tool's smaller one is checked with its arguments.
        let patch = crate::rules::parse_patch(&text, crate::rules::CLI_PATCH_BYTES)?;
        check()?;
        let config = config.ok_or_else(|| anyhow::anyhow!("rules_not_found"))?;
        let head = response.selected_pin(None)?;
        anyhow::ensure!(
            parsed.pin.is_none_or(|pin| pin == head),
            "revision conflict: a proposed change applies to the admitted head only"
        );
        crate::architecture_core::check_supported(&patch)?;
        let proposed = crate::rules::proposed_rules(&patch, config)?;
        check()?;
        let head_core = self.architecture_core_for_read(
            response,
            head,
            Some(config),
            CoreNeeds {
                rules: true,
                metrics: false,
                compute_older_pin: false,
            },
            check,
        )?;
        let side = |config, core, explain| crate::architecture_read::DiffInput {
            response,
            config,
            core,
            workspace: None,
            explain,
        };
        // A patch of paths indexing ignores changes no core: its proposal is the head.
        if proposed.is_none()
            && let Some(files) = crate::architecture_core::inert(&patch)
        {
            let mut payload = crate::store::EvidenceResponse::rules_diff_of(
                parsed,
                side(config, &head_core, true),
                side(config, &head_core, false),
                check,
            )?;
            crate::rules::proposal_answer(
                &mut payload,
                crate::rules::descriptor(config),
                crate::architecture_core::proposal_value(&patch.digest, &files),
            );
            crate::mcp::architecture::retain_valid_next_calls(&mut payload);
            return Ok(payload);
        }
        let proposed = proposed.map(Arc::new);
        let digest = patch.digest.clone();
        let request = crate::http::architecture::ProposalRequest {
            key: crate::http::architecture::ProposalKey {
                pin: head,
                rules_hash: Some(config.content_hash.clone()),
                digest: digest.clone(),
            },
            patch: Arc::new(patch),
            rules: proposed.clone(),
        };
        let proposal = self.resources()?.scheduler.architecture_proposal(
            Arc::new(request),
            Duration::ZERO,
            check,
        )?;
        let later = proposed.as_deref().unwrap_or(config);
        let mut payload = crate::store::EvidenceResponse::rules_diff_of(
            parsed,
            side(config, &head_core, true),
            side(later, &proposal.core, false),
            check,
        )?;
        crate::rules::proposal_answer(
            &mut payload,
            crate::rules::descriptor(config),
            crate::architecture_core::proposal_value(&digest, &proposal.files),
        );
        crate::mcp::architecture::retain_valid_next_calls(&mut payload);
        Ok(payload)
    }

    /// #1459: the rules diff whose base is another worktree's admitted head. Each side is read
    /// in its own checkout's admitted `response`, under its own worktree's rules file, read once,
    /// and evaluated as `rules check` evaluates its revision; the later side is this checkout's
    /// head, or its `expectedBasis`. Each side's hints name its worktree root. A failure of
    /// the base's rules file is `rules_not_found: base workspace`, or the located `invalid_rules`
    /// with [`BaseRulesSide`] as its context.
    #[allow(clippy::too_many_arguments)]
    pub fn rules_diff_across(
        &self,
        response: &CheckoutEvidence,
        root: &str,
        base: &CheckoutRuntime,
        base_response: &CheckoutEvidence,
        base_root: &str,
        arguments: &serde_json::Value,
        check: &mut (impl FnMut() -> anyhow::Result<()> + Send),
    ) -> anyhow::Result<serde_json::Value> {
        let parsed = crate::store::EvidenceResponse::architecture_arguments("diff", arguments)?;
        anyhow::ensure!(parsed.base.is_none(), "invalid_request: base");
        check()?;
        let config = response
            .architecture_config("diff", &parsed)?
            .ok_or_else(|| anyhow::anyhow!("rules_not_found"))?;
        // #1569: the base worktree's bundle, its nested apps decided by its own head.
        let base_config = base_response
            .rules_bundle_at(None)
            .map_err(|error| match crate::rules::diagnostic(&error) {
                Some(_) => error.context(BaseRulesSide),
                None if error.to_string() == "rules_not_found" => {
                    anyhow::anyhow!("rules_not_found: base workspace")
                }
                None => error,
            })?
            .ok_or_else(|| anyhow::anyhow!("rules_not_found: base workspace"))?;
        let head_pin = response.selected_pin(parsed.pin())?;
        let base_pin = base_response.selected_pin(None)?;
        let needs = CoreNeeds {
            rules: true,
            metrics: false,
            compute_older_pin: true,
        };
        let base_core = base.architecture_core_for_read(
            base_response,
            base_pin,
            Some(&base_config),
            needs,
            &mut *check,
        )?;
        let head_core =
            self.architecture_core_for_read(response, head_pin, Some(&config), needs, &mut *check)?;
        let later_is_head = head_pin == response.selected_pin(None)?;
        let side =
            |response, config, core, workspace, explain| crate::architecture_read::DiffInput {
                response,
                config,
                core,
                workspace: Some(workspace),
                explain,
            };
        let mut payload = crate::store::EvidenceResponse::rules_diff_of(
            &parsed,
            side(base_response, &base_config, &base_core, base_root, true),
            side(response, &config, &head_core, root, later_is_head),
            check,
        )?;
        crate::mcp::architecture::retain_valid_next_calls(&mut payload);
        Ok(payload)
    }

    /// One paged Architecture detail read, bounded like the summary.
    pub fn architecture_details_response(
        &self,
        query: &crate::architecture_details::Query,
        check: &mut (impl FnMut() -> anyhow::Result<()> + Send),
        hooks: MetricsResponseHooks<'_>,
        max_bytes: usize,
    ) -> anyhow::Result<(Vec<u8>, bool)> {
        let wait = self.resources()?.scheduler.architecture_browser_wait();
        self.await_architecture(
            Some(query.pin),
            ArchitectureRules::Evaluated,
            true,
            Instant::now() + wait,
            check,
        );
        self.projected_response(check, hooks, max_bytes, |response, check| {
            check()?;
            let config = response.architecture_details_config(query)?;
            let mut check = || check();
            let core = self.architecture_core_for_read(
                response,
                query.pin,
                Some(&config),
                CoreNeeds {
                    rules: true,
                    metrics: false,
                    compute_older_pin: false,
                },
                &mut check,
            )?;
            response.architecture_details_at(query, &config, &core, &mut check)
        })
    }

    fn projected_response<P: serde::Serialize, F: FnMut() -> anyhow::Result<()> + Send>(
        &self,
        check: &mut F,
        hooks: MetricsResponseHooks<'_>,
        max_bytes: usize,
        materialize: impl FnOnce(
            &CheckoutEvidence,
            &mut (dyn FnMut() -> anyhow::Result<()> + Send),
        ) -> anyhow::Result<P>,
    ) -> anyhow::Result<(Vec<u8>, bool)> {
        use serde::Serialize;
        struct Bounded<'a, F> {
            bytes: Vec<u8>,
            check: &'a mut F,
            on_write: &'a mut dyn FnMut(usize),
            max_bytes: usize,
            failure: Option<anyhow::Error>,
        }
        impl<F: FnMut() -> anyhow::Result<()>> std::io::Write for Bounded<'_, F> {
            fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
                (self.on_write)(self.bytes.len());
                if let Err(error) = (self.check)() {
                    self.failure = Some(error);
                    return Err(std::io::Error::other("metrics check failed"));
                }
                if data.len() > self.max_bytes.saturating_sub(self.bytes.len()) {
                    self.failure = Some(anyhow::anyhow!("response_too_large"));
                    return Err(std::io::Error::other("response_too_large"));
                }
                self.bytes.extend_from_slice(data);
                Ok(data.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        struct Envelope<'a, P> {
            catching_up: bool,
            payload: &'a P,
        }
        let (response, catching_up) = self.evidence_response()?;
        (hooks.before_work)();
        check()?;
        let payload = match materialize(&response, &mut || {
            (hooks.on_progress)();
            check()
        }) {
            Ok(payload) => payload,
            Err(error) => {
                // Located config failures are public evidence too. Fence and bound
                // them before the HTTP layer preserves the structured diagnostic.
                if let Some(diagnostic) = crate::rules::diagnostic(&error) {
                    crate::metrics::serialize_checked(
                        &serde_json::json!({"error": diagnostic}),
                        max_bytes,
                        check,
                    )?;
                    (hooks.before_finish)();
                    check()?;
                    response.finish(())?;
                    (hooks.after_finish)();
                    check()?;
                }
                return Err(error);
            }
        };
        let mut writer = Bounded {
            bytes: Vec::new(),
            check,
            on_write: hooks.on_write,
            max_bytes,
            failure: None,
        };
        let encoded = serde_json::to_writer(
            &mut writer,
            &Envelope {
                catching_up,
                payload: &payload,
            },
        );
        if let Some(error) = writer.failure.take() {
            return Err(error);
        }
        encoded.map_err(|_| anyhow::anyhow!("bounded_work: metrics serialization failed"))?;
        (writer.check)()?;
        (hooks.before_finish)();
        (writer.check)()?;
        let bytes = response.finish(writer.bytes)?;
        (hooks.after_finish)();
        (writer.check)()?;
        Ok((bytes, catching_up))
    }
}

#[cfg(test)]
mod workspace_inventory_tests {
    use super::*;

    #[test]
    fn workspace_inventory_1775_unavailable_keeps_describe_state() {
        // Both describe and workspace use this projection of a failed passive
        // inventory. In particular a bounded assignment is not a building core.
        for message in [
            "store_unavailable: passive inventory",
            "bounded_work: app assignment",
        ] {
            assert_eq!(
                passive_apps(Err(anyhow::anyhow!(message))).unwrap(),
                serde_json::json!({"state":"unavailable","items":[],"noApp":null})
            );
        }
        let ready = serde_json::json!({"state":"ready","items":[],"noApp":{"fileCount":2}});
        assert_eq!(passive_apps(Ok(ready.clone())).unwrap(), ready);
        let config_error = crate::rules::parse("version = [")
            .err()
            .expect("invalid rules");
        assert_eq!(
            passive_apps(Err(config_error)).unwrap()["state"],
            "invalidRules"
        );
        let building = http::architecture::ArchitectureBuilding {
            pin: IndexPin {
                index_generation: uuid::Uuid::nil(),
                index_revision: 1,
            },
            progress: None,
            rules: http::architecture::CoreRules::Exactly(None).into(),
            proposal: None,
        };
        assert_eq!(
            passive_apps(Err(building.into())).unwrap()["state"],
            "building"
        );
        assert!(passive_apps(Err(anyhow::anyhow!("deadline_exceeded: inventory"))).is_err());
    }
}
