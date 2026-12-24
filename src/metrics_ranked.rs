//! Ranked callable projections over the ordinary pinned metrics document traversal.
use crate::metrics::{DeclarationMetrics, Score};
use crate::metrics_read::{MetricsOptions, PreparedMetrics};
use crate::model::IndexPin;
use crate::native_records::{DeclarationRole, DocumentKey, Range};
use crate::store::EvidenceResponse;
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::str::FromStr;

pub const MAX_UINT: u64 = 9_007_199_254_740_991;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RankedMetric {
    Cognitive,
    Cyclomatic,
    Loc,
    Parameters,
}

impl FromStr for RankedMetric {
    type Err = anyhow::Error;

    fn from_str(value: &str) -> Result<Self> {
        match value {
            "cognitive" => Ok(Self::Cognitive),
            "cyclomatic" => Ok(Self::Cyclomatic),
            "loc" => Ok(Self::Loc),
            "parameters" => Ok(Self::Parameters),
            _ => anyhow::bail!("invalid metric"),
        }
    }
}

impl RankedMetric {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Cognitive => "cognitive",
            Self::Cyclomatic => "cyclomatic",
            Self::Loc => "loc",
            Self::Parameters => "parameters",
        }
    }

    fn value(self, score: &Score) -> usize {
        match self {
            Self::Cognitive => score.cognitive,
            Self::Cyclomatic => score.cyclomatic,
            Self::Loc => score.loc,
            Self::Parameters => score.parameters,
        }
    }
}

#[derive(Debug, Clone)]
pub struct RankedMetricsOptions {
    pub pin: Option<IndexPin>,
    pub scope: String,
    pub app: Option<String>,
    pub source_set_id: Option<String>,
    pub path: Option<String>,
    pub role: String,
    pub metric: RankedMetric,
    pub min: Option<u64>,
    pub limit: u64,
    pub offset: u64,
}

impl RankedMetricsOptions {
    pub fn new(metric: RankedMetric) -> Self {
        Self {
            pin: None,
            scope: "revision".into(),
            app: None,
            source_set_id: None,
            path: None,
            role: "all".into(),
            metric,
            min: None,
            limit: 20,
            offset: 0,
        }
    }

    /// Shared selector and numeric validation; adapters retain their own wire error codes.
    pub fn validate(&self) -> Result<()> {
        ensure!(
            matches!(self.scope.as_str(), "revision" | "directory"),
            "invalid scope"
        );
        self.selection().validate_transport()?;
        ensure!(
            self.app.as_ref().is_none_or(|app| {
                self.scope == "revision" && !app.is_empty() && app.len() <= 4096
            }),
            "invalid app"
        );
        ensure!(self.min.is_none_or(|min| min <= MAX_UINT), "invalid min");
        ensure!(self.offset <= MAX_UINT, "invalid offset");
        ensure!(
            self.offset == 0 || self.pin.is_some(),
            "invalid continuation: expectedBasis/--pin is required for a nonzero offset"
        );
        ensure!((1..=50).contains(&self.limit), "invalid limit");
        Ok(())
    }

    fn selection(&self) -> MetricsOptions {
        MetricsOptions {
            pin: self.pin,
            scope: self.scope.clone(),
            source_set_id: self.source_set_id.clone(),
            path: self.path.clone(),
            role: self.role.clone(),
            ..MetricsOptions::default()
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RankedMetricsRow {
    pub source_set_id: String,
    pub language: String,
    pub path: String,
    pub sid: String,
    pub range: Range,
    pub name: Option<String>,
    pub kind: String,
    pub role: DeclarationRole,
    pub value: usize,
    /// Cognitive, cyclomatic, LOC and parameters, without changing the classic wire row.
    #[serde(skip)]
    pub(crate) scores: [usize; 4],
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RankedMetricsPage {
    pub offset: u64,
    pub next_offset: Option<u64>,
    pub total: u64,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RankedMetricsPayload {
    pub metrics_version: &'static str,
    pub index_generation: String,
    pub index_revision: u64,
    pub scope: String,
    pub app: Option<String>,
    pub source_set_id: Option<String>,
    pub path: Option<String>,
    pub role: String,
    pub metric: RankedMetric,
    pub min: Option<u64>,
    pub eligible_count: u64,
    pub crossing_count: u64,
    pub declarations: Vec<RankedMetricsRow>,
    pub page: RankedMetricsPage,
    pub partial_files: Vec<crate::syntax_bounds::PartialFile>,
}

pub(crate) struct RankedCollector<'a> {
    options: &'a RankedMetricsOptions,
    files: Option<&'a BTreeSet<String>>,
    documents: Option<&'a BTreeSet<DocumentKey>>,
    eligible: u64,
    rows: Vec<RankedMetricsRow>,
}

impl RankedCollector<'_> {
    pub(crate) fn includes(&self, document: &DocumentKey) -> bool {
        self.files
            .is_none_or(|files| files.contains(&document.path))
            && self
                .documents
                .is_none_or(|documents| documents.contains(document))
    }

    pub(crate) fn accept(
        &mut self,
        rows: Vec<DeclarationMetrics>,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<()> {
        for row in rows {
            check()?;
            if self.options.role != "all" && self.options.role != row.role.as_str() {
                continue;
            }
            self.eligible += 1;
            let value = self.options.metric.value(&row.metrics);
            if self.options.min.is_some_and(|min| (value as u64) < min) {
                continue;
            }
            self.rows.push(RankedMetricsRow {
                source_set_id: row.source_set_id,
                language: row.language,
                path: row.path,
                sid: row.sid,
                range: row.range,
                name: row.name,
                kind: row.kind,
                role: row.role,
                value,
                scores: [
                    row.metrics.cognitive,
                    row.metrics.cyclomatic,
                    row.metrics.loc,
                    row.metrics.parameters,
                ],
            });
        }
        Ok(())
    }
}

pub(crate) struct ScopedRankedMetrics {
    pub(crate) rows: Vec<RankedMetricsRow>,
    pub(crate) eligible_count: u64,
    pub(crate) partial_files: Vec<crate::syntax_bounds::PartialFile>,
}

fn compare_rows(a: &RankedMetricsRow, b: &RankedMetricsRow) -> std::cmp::Ordering {
    b.value.cmp(&a.value).then_with(|| {
        (
            &a.source_set_id,
            &a.language,
            &a.path,
            a.range.start,
            a.range.end,
            &a.sid,
        )
            .cmp(&(
                &b.source_set_id,
                &b.language,
                &b.path,
                b.range.start,
                b.range.end,
                &b.sid,
            ))
    })
}

impl EvidenceResponse {
    /// Explore selects complete document identities before traversal. In particular, a
    /// partial document with no measured callable still contributes its partial-file row.
    /// Classic selectors and their validation remain on `ranked_metrics_at_prepared`.
    pub(crate) fn ranked_metrics_in(
        &self,
        metric: RankedMetric,
        documents: &BTreeSet<DocumentKey>,
        prepared: Option<PreparedMetrics<'_>>,
        check: &mut (impl FnMut() -> Result<()> + Send),
    ) -> Result<ScopedRankedMetrics> {
        let options = RankedMetricsOptions::new(metric);
        let mut collector = RankedCollector {
            options: &options,
            files: None,
            documents: Some(documents),
            eligible: 0,
            rows: Vec::new(),
        };
        let metadata = self.visit_metrics(
            &options.selection(),
            None,
            false,
            prepared,
            Some(&mut collector),
            check,
        )?;
        check()?;
        collector.rows.sort_by(compare_rows);
        check()?;
        Ok(ScopedRankedMetrics {
            rows: collector.rows,
            eligible_count: collector.eligible,
            partial_files: metadata.partial_files,
        })
    }

    /// A revision or directory read. App reads require the runtime's selected-pin assignment.
    pub fn ranked_metrics_at(
        &self,
        options: &RankedMetricsOptions,
        check: &mut (impl FnMut() -> Result<()> + Send),
    ) -> Result<RankedMetricsPayload> {
        ensure!(
            options.app.is_none(),
            "invalid app: requires runtime assignment"
        );
        self.ranked_metrics_at_prepared(options, None, None, check)
    }

    pub(crate) fn ranked_metrics_at_prepared(
        &self,
        options: &RankedMetricsOptions,
        files: Option<&BTreeSet<String>>,
        prepared: Option<PreparedMetrics<'_>>,
        check: &mut (impl FnMut() -> Result<()> + Send),
    ) -> Result<RankedMetricsPayload> {
        options.validate()?;
        ensure!(
            options.app.is_some() == files.is_some(),
            "invalid app assignment"
        );
        let mut collector = RankedCollector {
            options,
            files,
            documents: None,
            eligible: 0,
            rows: Vec::new(),
        };
        let metadata = self.visit_metrics(
            &options.selection(),
            None,
            false,
            prepared,
            Some(&mut collector),
            check,
        )?;
        check()?;
        collector.rows.sort_by(compare_rows);
        check()?;
        let total = collector.rows.len() as u64;
        ensure!(
            options.offset <= total,
            "range_too_large: offset exceeds total"
        );
        let declarations = collector
            .rows
            .into_iter()
            .skip(options.offset as usize)
            .take(options.limit as usize)
            .map(|row| {
                check()?;
                Ok(row)
            })
            .collect::<Result<Vec<_>>>()?;
        let end = options.offset + declarations.len() as u64;
        check()?;
        Ok(RankedMetricsPayload {
            metrics_version: crate::metrics::VERSION,
            index_generation: metadata.index_generation,
            index_revision: metadata.index_revision,
            scope: options.scope.clone(),
            app: options.app.clone(),
            source_set_id: options.source_set_id.clone(),
            path: options.path.clone(),
            role: options.role.clone(),
            metric: options.metric,
            min: options.min,
            eligible_count: collector.eligible,
            crossing_count: total,
            declarations,
            page: RankedMetricsPage {
                offset: options.offset,
                next_offset: (end < total).then_some(end),
                total,
            },
            partial_files: metadata.partial_files,
        })
    }
}

#[cfg(all(test, feature = "test-support"))]
mod tests {
    use super::*;
    use crate::store::selected_read_once_tests::published_store;

    #[test]
    fn explore_metrics_1775_complete_document_scope_and_prepared_rows() {
        let (_state, _root, store) = published_store(3);
        let response = store.evidence_response().unwrap();
        let pin = response.selected_pin(None).unwrap();
        let documents = response.mcp_native_documents(None, &mut || Ok(())).unwrap();
        let selected = documents
            .iter()
            .find(|document| document.path == "f1.js")
            .unwrap();
        let scope = BTreeSet::from([selected.clone()]);
        let core = response
            .architecture_core_at(pin, None, true, &mut || Ok(()), &|_| {})
            .unwrap();
        for (index, metric) in [
            RankedMetric::Cognitive,
            RankedMetric::Cyclomatic,
            RankedMetric::Loc,
            RankedMetric::Parameters,
        ]
        .into_iter()
        .enumerate()
        {
            let classic = response
                .ranked_metrics_at(&RankedMetricsOptions::new(metric), &mut || Ok(()))
                .unwrap();
            let expected: Vec<_> = classic
                .declarations
                .into_iter()
                .filter(|row| row.path == selected.path)
                .collect();
            for prepared in [
                None,
                Some(PreparedMetrics {
                    pin,
                    documents: core.metrics().unwrap(),
                }),
            ] {
                let scoped = response
                    .ranked_metrics_in(metric, &scope, prepared, &mut || Ok(()))
                    .unwrap();
                assert_eq!(scoped.eligible_count, 1);
                assert_eq!(
                    serde_json::to_value(&scoped.rows).unwrap(),
                    serde_json::to_value(&expected).unwrap()
                );
                assert_eq!(scoped.rows[0].scores[index], scoped.rows[0].value);
                assert!(scoped.partial_files.is_empty());
            }
        }
        for component in 0..3 {
            let mut other = selected.clone();
            match component {
                0 => other.source_set_id.push_str("-other"),
                1 => other.language = "typescript".into(),
                _ => other.path.push_str(".other"),
            }
            let scoped = response
                .ranked_metrics_in(
                    RankedMetric::Loc,
                    &BTreeSet::from([other]),
                    None,
                    &mut || Ok(()),
                )
                .unwrap();
            assert!(scoped.rows.is_empty(), "document component {component}");
            assert_eq!(scoped.eligible_count, 0);
            assert!(scoped.partial_files.is_empty());
        }
        let scoped = response
            .ranked_metrics_in(RankedMetric::Loc, &BTreeSet::new(), None, &mut || Ok(()))
            .unwrap();
        assert_eq!(scoped.eligible_count, 0);
        let missing = response
            .ranked_metrics_in(
                RankedMetric::Loc,
                &scope,
                Some(PreparedMetrics {
                    pin,
                    documents: &Default::default(),
                }),
                &mut || Ok(()),
            )
            .err()
            .expect("an incomplete matching prepared map must fail");
        assert_eq!(
            missing.to_string(),
            "store_unavailable: prepared metrics document"
        );
        let wrong_pin = IndexPin {
            index_revision: pin.index_revision + 1,
            ..pin
        };
        let fallback = response
            .ranked_metrics_in(
                RankedMetric::Loc,
                &scope,
                Some(PreparedMetrics {
                    pin: wrong_pin,
                    documents: &Default::default(),
                }),
                &mut || Ok(()),
            )
            .unwrap();
        assert_eq!(fallback.eligible_count, 1);
    }

    #[test]
    fn metrics_ranked_ordering_every_tie_component() {
        use std::cmp::Ordering::{Greater, Less};
        let base = RankedMetricsRow {
            source_set_id: "a".into(),
            language: "javascript".into(),
            path: "a.js".into(),
            sid: "a".into(),
            range: Range { start: 1, end: 2 },
            name: None,
            kind: "function".into(),
            role: DeclarationRole::Production,
            value: 1,
            scores: [0; 4],
        };
        for field in 0..7 {
            let mut later = base.clone();
            match field {
                0 => later.value = 0,
                1 => later.source_set_id = "b".into(),
                2 => later.language = "typescript".into(),
                3 => later.path = "b.js".into(),
                4 => later.range.start = 2,
                5 => later.range.end = 3,
                _ => later.sid = "b".into(),
            }
            assert_eq!(compare_rows(&base, &later), Less, "component {field}");
            assert_eq!(compare_rows(&later, &base), Greater, "component {field}");
        }
    }

    #[test]
    fn metrics_ranked_prepared_pin_and_completeness() {
        let (_state, _root, store) = published_store(3);
        let response = store.evidence_response().unwrap();
        let pin = response.selected_pin(None).unwrap();
        let core = response
            .architecture_core_at(pin, None, true, &mut || Ok(()), &|_| {})
            .unwrap();
        let mut documents = core.metrics().unwrap().clone();
        for metric in [
            RankedMetric::Cognitive,
            RankedMetric::Cyclomatic,
            RankedMetric::Loc,
            RankedMetric::Parameters,
        ] {
            let options = RankedMetricsOptions::new(metric);
            let fresh = response
                .ranked_metrics_at(&options, &mut || Ok(()))
                .unwrap();
            let prepared = response
                .ranked_metrics_at_prepared(
                    &options,
                    None,
                    Some(PreparedMetrics {
                        pin,
                        documents: &documents,
                    }),
                    &mut || Ok(()),
                )
                .unwrap();
            assert_eq!(
                serde_json::to_value(&fresh).unwrap(),
                serde_json::to_value(prepared).unwrap()
            );
            let ordinary = MetricsOptions {
                top_cognitive: Some(10),
                ..Default::default()
            };
            let fresh = response.metrics_at(&ordinary, &mut || Ok(())).unwrap();
            let prepared = response
                .metrics_at_prepared(
                    &ordinary,
                    Some(PreparedMetrics {
                        pin,
                        documents: &documents,
                    }),
                    &mut || Ok(()),
                )
                .unwrap();
            assert_eq!(
                serde_json::to_value(fresh).unwrap(),
                serde_json::to_value(prepared).unwrap()
            );
        }
        documents.pop_first();
        let options = RankedMetricsOptions::new(RankedMetric::Loc);
        let missing = response
            .ranked_metrics_at_prepared(
                &options,
                None,
                Some(PreparedMetrics {
                    pin,
                    documents: &documents,
                }),
                &mut || Ok(()),
            )
            .unwrap_err();
        assert_eq!(
            missing.to_string(),
            "store_unavailable: prepared metrics document"
        );
        let mismatched = IndexPin {
            index_revision: pin.index_revision + 1,
            ..pin
        };
        documents.clear();
        let fallback = response
            .ranked_metrics_at_prepared(
                &options,
                None,
                Some(PreparedMetrics {
                    pin: mismatched,
                    documents: &documents,
                }),
                &mut || Ok(()),
            )
            .unwrap();
        assert_eq!(
            fallback.eligible_count, 3,
            "wrong-pin map is a whole-read cache miss"
        );
        let ordinary = response
            .metrics_at_prepared(
                &MetricsOptions::default(),
                Some(PreparedMetrics {
                    pin: mismatched,
                    documents: &documents,
                }),
                &mut || Ok(()),
            )
            .unwrap();
        assert_eq!(ordinary.files.len(), 3);
    }
}
