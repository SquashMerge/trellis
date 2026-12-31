//! #2103: what a search hit says beyond its row: whether its lookup key names it alone, so that
//! the key can be its target, and the first lines of its code.
use super::*;

/// The longest lookup key that is a target. Even with every byte escaped, a call that passes it
/// fits into a request.
const TARGET_KEY_BYTES: usize = 2_048;

/// The first whole lines of a declaration's cached source.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct McpCode {
    /// `None` when not even the first line can be shown.
    pub text: Option<String>,
    /// `text` doesn't show the whole declaration.
    pub cut: bool,
}

impl McpSelectedLines {
    /// `lines` from the first one on, while each is UTF-8 and their JSON text, quotes and
    /// escapes included, takes at most `limit` bytes.
    fn first_lines(&self, lines: Option<McpLines>, limit: usize) -> McpCode {
        let nothing = McpCode {
            text: None,
            cut: true,
        };
        let Some((lines, (from, _))) =
            lines.and_then(|lines| Some((lines, self.line(lines.start)?)))
        else {
            return nothing;
        };
        let total = lines.end - lines.start + 1;
        let mut text = String::new();
        let mut shown = 0;
        let mut bytes = 2;
        for (start, end) in mcp_lf_lines(&self.bytes[from..]).take(total as usize) {
            let line = &self.bytes[from + start..from + end];
            // JSON text is never shorter than the source, so a long line isn't encoded.
            if bytes + line.len() > limit {
                break;
            }
            let Ok(line) = std::str::from_utf8(line) else {
                break;
            };
            bytes += serde_json::Value::from(line).to_string().len() - 2;
            if bytes > limit {
                break;
            }
            text.push_str(line);
            shown += 1;
        }
        if shown == 0 {
            return nothing;
        }
        McpCode {
            text: Some(text),
            cut: shown < total,
        }
    }
}

impl EvidenceResponse {
    /// For each of `found`, the first lines of its code, as [`McpSelectedLines::first_lines`]
    /// cuts them.
    pub fn mcp_first_lines(
        &self,
        found: &McpFindWithLines,
        limit: usize,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<Vec<McpCode>> {
        let selected = self.selected(Some(found.pin))?;
        let mut cache = BTreeMap::new();
        found
            .symbols
            .iter()
            .map(|found_symbol| {
                check()?;
                let symbol = &found_symbol.symbol;
                let proof = found
                    .provenance
                    .iter()
                    .find(|proof| *proof.id == *symbol.declaration.provenance_id)
                    .ok_or_else(|| {
                        self.corrupt_evidence("store_unavailable: find provenance absent")
                    })?;
                let source = self.mcp_checked_source(
                    &mut cache,
                    &selected,
                    &symbol.declaration,
                    &symbol.content_hash,
                    proof,
                )?;
                Ok(source.lines.first_lines(found_symbol.source.lines, limit))
            })
            .collect()
    }

    /// For each of `found`, whether [`Self::mcp_resolve_native`] resolves its stable lookup key
    /// to it alone. The key can also be another declaration's whole name, or the key of one in
    /// this document or in another whose path it starts with, since a path may contain `::`.
    /// A key too long for a call isn't unique either.
    pub fn mcp_keys_are_unique(
        &self,
        found: &McpFindWithLines,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<Vec<bool>> {
        let selected = self.selected(Some(found.pin))?;
        let mut unique = Vec::with_capacity(found.symbols.len());
        for symbol in &found.symbols {
            check()?;
            unique.push(match &symbol.source.stable_lookup_key {
                Some(key) if key.len() <= TARGET_KEY_BYTES => {
                    self.key_names_only(&selected, key, &symbol.symbol.declaration, check)?
                }
                _ => false,
            });
        }
        Ok(unique)
    }

    fn key_names_only(
        &self,
        selected: &ReadRevision,
        key: &str,
        declaration: &Declaration,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<bool> {
        let named: bool = self
            .db
            .prepare_cached(
                "SELECT EXISTS(SELECT 1 FROM native_version_declarations d
                     JOIN revision_documents m ON m.vid=d.vid AND m.revision_id=?1
                     WHERE d.name=?2)
                 OR EXISTS(SELECT 1 FROM native_version_declarations d
                     JOIN revision_documents m ON m.vid=d.vid AND m.revision_id=?1
                     WHERE d.lookup_key=?2)",
            )?
            .query_row(params![selected.key, key], |row| row.get(0))?;
        if named {
            return Ok(false);
        }
        let mut languages = self.db.prepare_cached(
            "SELECT language FROM revision_documents WHERE revision_id=?1 AND path=?2",
        )?;
        for (end, _) in key.match_indices("::") {
            check()?;
            let path = &key[..end];
            let languages = languages
                .query_map(params![selected.key, path], |row| row.get(0))?
                .collect::<rusqlite::Result<Vec<String>>>()?;
            for language in languages {
                let document = DocumentKey {
                    source_set_id: declaration.document.source_set_id.clone(),
                    language,
                    path: path.to_owned(),
                };
                let own = document == *declaration.document;
                let Some(scope) = v8_native_scope_for(&self.db, &document, selected)? else {
                    continue;
                };
                let keys = match self.mcp_document_lookup_keys(selected, &scope, None) {
                    Ok(keys) => keys,
                    // Resolving the key would fail on this document too.
                    Err(error) if lookup_keys_refused(&error) => return Ok(false),
                    Err(error) => return Err(error),
                };
                if keys
                    .iter()
                    .any(|(id, other)| other == key && !(own && *id == declaration.syntax_id))
                {
                    return Ok(false);
                }
            }
        }
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn code(source: &[u8], start: u64, end: u64, limit: usize) -> McpCode {
        McpSelectedLines::new(source.to_vec()).first_lines(Some(McpLines { start, end }), limit)
    }

    fn shown(text: &str, cut: bool) -> McpCode {
        McpCode {
            text: Some(text.into()),
            cut,
        }
    }

    const NOTHING: McpCode = McpCode {
        text: None,
        cut: true,
    };

    #[test]
    fn first_lines_are_whole_and_keep_their_line_feeds() {
        let source = b"// a\nfn a() {} fn b() {\n}\nfn c() {}";
        assert_eq!(
            code(source, 2, 3, 600),
            shown("fn a() {} fn b() {\n}\n", false)
        );
        // The last line of a file may have no line feed.
        assert_eq!(code(source, 4, 4, 600), shown("fn c() {}", false));
    }

    #[test]
    fn the_limit_counts_the_json_text() {
        // `"\t\"a\"\n"`, with its quotes and escapes, is 11 bytes.
        let source = b"\t\"a\"\nb\n";
        assert_eq!(code(source, 1, 2, 14), shown("\t\"a\"\nb\n", false));
        assert_eq!(code(source, 1, 2, 13), shown("\t\"a\"\n", true));
        assert_eq!(code(source, 1, 2, 11), shown("\t\"a\"\n", true));
        assert_eq!(code(source, 1, 2, 10), NOTHING);
    }

    #[test]
    fn a_long_or_invalid_line_ends_the_code() {
        let long = [b"a\n".to_vec(), vec![b'x'; 700], b"\nb\n".to_vec()].concat();
        assert_eq!(code(&long, 1, 3, 600), shown("a\n", true));
        assert_eq!(code(&long, 2, 3, 600), NOTHING);
        let latin = b"a\n\xe9\nb\n";
        assert_eq!(code(latin, 1, 3, 600), shown("a\n", true));
        assert_eq!(code(latin, 2, 2, 600), NOTHING);
        // Invalid text outside the declaration doesn't matter.
        assert_eq!(code(latin, 3, 3, 600), shown("b\n", false));
        assert_eq!(
            McpSelectedLines::new(Vec::new()).first_lines(None, 600),
            NOTHING
        );
    }
}
