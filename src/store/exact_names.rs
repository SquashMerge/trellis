//! `trellis_search`'s exact-name tier (#1744): W2's exact-name rows, by app and then role.
use super::*;
use crate::search_vocab::{SearchCandidateKey, SearchRole};

/// The exact-name tier of one query, at most `limit` rows in W2's order.
#[derive(Debug, PartialEq, Eq)]
pub struct ExactNames {
    pub keys: Vec<SearchCandidateKey>,
    /// Known exact-name rows were left out by the limit.
    pub more: bool,
    /// The app scan stopped before the ranked names ran out, so rows past it are unknown.
    pub stopped: bool,
}

impl EvidenceResponse {
    /// The declarations whose ASCII-folded name equals `query`. With `files`, W2's own app
    /// selection comes first: the rows in those files among its first
    /// [`super::mcp_read::APP_FIND_SCAN`] ranked names (#851). `role` then filters.
    pub fn mcp_exact_names(
        &self,
        query: &str,
        limit: usize,
        role: SearchRole,
        files: Option<&BTreeSet<String>>,
        pin: IndexPin,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<ExactNames> {
        let role = super::search::search_role_filter(role);
        self.search_read(check, |check| {
            let selected = self.selected(Some(pin))?;
            let mut keys = Vec::new();
            let mut stopped = false;
            if let Some(files) = files {
                let lookahead = i64::try_from(super::mcp_read::APP_FIND_SCAN)?;
                let (hits, full) = super::symbol_trigrams::w2_exact_hits(
                    &self.db,
                    &selected.key,
                    query,
                    lookahead,
                )?;
                stopped = full;
                let mut place = self.db.prepare(
                    "SELECT d.vid,m.path,d.role FROM document_versions v
                     JOIN revision_documents m ON m.vid=v.vid AND m.revision_id=?1
                     JOIN native_version_declarations d ON d.vid=v.vid AND d.syntax_id=?3
                     WHERE v.id=?2",
                )?;
                for (version, syntax_id) in hits {
                    check()?;
                    let sid = super::id_codec::encode_sid(&syntax_id)
                        .context("store_unavailable: invalid exact-name syntax ID")?;
                    let (version_id, path, found): (i64, String, String) = storage_result(
                        place.query_row(params![selected.key, version, sid], |row| {
                            Ok((row.get(0)?, row.get(1)?, row.get(2)?))
                        }),
                    )?;
                    if files.contains(&path) && role.is_none_or(|role| role == found) {
                        keys.push(SearchCandidateKey {
                            version_id,
                            syntax_id,
                        });
                    }
                }
            } else {
                let rows = super::symbol_trigrams::w2_exact_names(
                    &self.db,
                    &selected.key,
                    query,
                    role,
                    i64::try_from(limit + 1)?,
                )?;
                keys.extend(
                    rows.into_iter()
                        .map(|(version_id, syntax_id)| SearchCandidateKey {
                            version_id,
                            syntax_id,
                        }),
                );
            }
            let more = keys.len() > limit;
            keys.truncate(limit);
            Ok(ExactNames {
                keys,
                more,
                stopped,
            })
        })
    }

    /// One page's declarations in order, whatever their kind: an exact-name row can be a
    /// field or variable, which has no search card.
    pub fn mcp_target_hydrate(
        &self,
        keys: &[SearchCandidateKey],
        pin: IndexPin,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<super::mcp_read::McpFindWithLines> {
        self.hydrate_ranked("native_version_declarations", keys, pin, check)
    }
}
