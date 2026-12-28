//! #1982: the declarations and manifests that an external name is compared with, from the
//! selected index.
use super::super::semantic_display::{CallSemantic, CalledAs};
use super::*;
use crate::own_names::{Checkout, Family, KINDS, Own, OwnNames};
use std::rc::Rc;

/// One lookup name's declarations in the selected documents of a family.
const DECLARATIONS: &str = "
    SELECT n.vid,n.syntax_id,v.path,v.language,n.kind,n.name,n.start_byte,n.end_byte
    FROM native_version_declarations n
    JOIN document_versions v ON v.vid=n.vid
    JOIN revision_documents m ON m.revision_id=?1 AND m.language=v.language AND m.path=v.path AND m.vid=v.vid
    WHERE n.lookup_key=?2 AND v.language IN (?3,?4) AND n.name IS NOT NULL
    ORDER BY v.path,n.start_byte,n.end_byte";

/// The captured manifests that name a package. The other inputs, lockfiles among them, stay in
/// the database.
const MANIFESTS: &str = "
    SELECT path,bytes FROM (
        SELECT json_extract(i.value,'$.path') AS path,json_extract(i.value,'$.bytes') AS bytes
        FROM native_revisions r,json_each(r.retained_dependencies) i WHERE r.id=?1
        UNION
        SELECT json_extract(i.value,'$.path'),json_extract(i.value,'$.bytes')
        FROM native_revisions r,json_each(r.retained_config) i WHERE r.id=?1)
    WHERE bytes IS NOT NULL AND (path IN ('package.json','Cargo.toml','pyproject.toml','setup.cfg')
        OR path LIKE '%/package.json' OR path LIKE '%/Cargo.toml')";

pub(super) struct Captured<'a> {
    pub db: &'a Connection,
    pub selected: &'a ReadRevision,
}

/// `bound`, the binding of a call written with the lookup name `called`, as `callers` uses it: with
/// no target if its external name may mean a declaration of the checkout.
pub(super) fn as_caller(
    bound: CallSemantic,
    site: CalledAs,
    called: &str,
    names: &mut OwnNames<Captured<'_>>,
    check: &mut dyn FnMut() -> Result<()>,
) -> Result<CallSemantic> {
    let may_be_own = match bound.external_name() {
        Some(name) if site != CalledAs::Property => names.may_be_own(name, called, check)?,
        _ => false,
    };
    Ok(if may_be_own {
        bound.without_external()
    } else {
        bound
    })
}

impl Checkout for Captured<'_> {
    fn declarations(
        &mut self,
        family: Family,
        name: &str,
        check: &mut dyn FnMut() -> Result<()>,
    ) -> Result<Vec<Own>> {
        let [one, other] = family.languages();
        let mut statement = self.db.prepare_cached(DECLARATIONS)?;
        let mut rows = statement.query(params![self.selected.key, name, one, other])?;
        let mut found = Vec::new();
        while let Some(row) = rows.next()? {
            check()?;
            let kind: String = row.get(4)?;
            if !KINDS.contains(&kind.as_str()) {
                continue;
            }
            let vid: i64 = row.get(0)?;
            let around: Vec<(String, Option<String>)> = self
                .db
                .prepare_cached(
                    "SELECT kind,name FROM native_version_declaration_ancestors WHERE vid=?1 AND syntax_id=?2 ORDER BY ordinal",
                )?
                .query_map(params![vid, row.get_ref(1)?.as_blob()?], |row| {
                    Ok((row.get(0)?, row.get(1)?))
                })?
                .collect::<rusqlite::Result<_>>()?;
            let range = offset(row.get(6)?)?..offset(row.get(7)?)?;
            let implementation = if around.iter().any(|(kind, _)| kind == "implementation") {
                self.db
                    .prepare_cached(
                        "SELECT start_byte,end_byte FROM native_version_declarations WHERE vid=?1 AND kind='implementation' AND start_byte<=?2 AND end_byte>=?3 ORDER BY start_byte DESC LIMIT 1",
                    )?
                    .query_row(params![vid, row.get::<_, i64>(6)?, row.get::<_, i64>(7)?], |row| {
                        Ok((row.get(0)?, row.get(1)?))
                    })
                    .optional()?
                    .map(|(start, end)| Ok::<_, anyhow::Error>(offset(start)?..offset(end)?))
                    .transpose()?
            } else {
                None
            };
            found.push(Own {
                path: row.get(2)?,
                language: row.get(3)?,
                kind,
                name: row.get(5)?,
                range,
                around,
                implementation,
            });
        }
        Ok(found)
    }

    fn manifests(&mut self) -> Result<BTreeMap<String, Vec<u8>>> {
        self.db
            .prepare_cached(MANIFESTS)?
            .query_map([&self.selected.key], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })?
            .map(|row| {
                let (path, bytes) = row?;
                let bytes = hex::decode(bytes).context(SelectedIntegrity(format!(
                    "incompatible_index: corrupt retained {path} bytes"
                )))?;
                Ok((path, bytes))
            })
            .collect()
    }

    fn source(&mut self, own: &Own) -> Result<Rc<[u8]>> {
        let source: Vec<u8> = self
            .db
            .prepare_cached(
                "SELECT v.source_bytes FROM revision_documents m JOIN document_versions v ON v.vid=m.vid WHERE m.revision_id=?1 AND m.language=?2 AND m.path=?3",
            )?
            .query_row(params![self.selected.key, own.language, own.path], |row| row.get(0))?;
        Ok(source.into())
    }
}

fn offset(value: i64) -> Result<usize> {
    usize::try_from(value).context(SelectedIntegrity(
        "incompatible_index: corrupt declaration range".into(),
    ))
}
