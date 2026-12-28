//! The names that several documents define, of which only some supply a measured target (#1995).
use super::*;

/// Rows one unit reads.
const UNIT_ROWS: usize = 1024;

/// Fills `split_names` from the complete captured discovery, a unit at a time: every
/// scip-typescript name in order, and each name's definition records. The position is kept between
/// units, so a name with very many definitions is cut into units too.
#[derive(Default)]
pub(super) struct SplitNames {
    /// The current name, or the last one when `open` is unset.
    symbol: String,
    open: bool,
    /// The last definition record read of the current name.
    claim: i64,
    /// The document of that record, and whether it was asked for a target. The first document
    /// isn't asked until there is a second one.
    document: Option<(i64, bool)>,
    supplied: bool,
    missing: bool,
}

impl SplitNames {
    /// Runs one unit, and returns whether it was the last.
    pub(super) fn advance(&mut self, ctx: &JoinCtx<'_>) -> Result<bool> {
        #[cfg(feature = "test-support")]
        let mut left = crate::semantic_batch::testing::begin_split_unit().unwrap_or(UNIT_ROWS);
        #[cfg(not(feature = "test-support"))]
        let mut left = UNIT_ROWS;
        while left > 0 {
            if !self.open {
                left -= 1;
                ctx.charge(1)?;
                ctx.check_cancel()?;
                let from = if self.symbol.is_empty() {
                    "scip-typescript "
                } else {
                    &self.symbol
                };
                let next: Option<String> = ctx
                    .conn
                    .prepare_cached(
                        "SELECT symbol FROM claims WHERE symbol>?1 AND symbol<'scip-typescript!' ORDER BY symbol LIMIT 1",
                    )?
                    .query_row([from], |row| row.get(0))
                    .optional()?;
                let Some(symbol) = next else {
                    return Ok(true);
                };
                *self = Self {
                    symbol,
                    open: true,
                    ..Self::default()
                };
            }
            self.open = self.read(ctx, &mut left)?;
        }
        Ok(false)
    }

    /// Reads the current name's next definition records, at most `left`. Returns whether the name
    /// may have more to say.
    fn read(&mut self, ctx: &JoinCtx<'_>, left: &mut usize) -> Result<bool> {
        // Only a Cargo target's claims have a `target_root`, so the index gives this order.
        let mut statement = ctx.conn.prepare_cached(
            "SELECT claim_id,source_ord FROM claims WHERE symbol=?1 AND presence=1 AND target_root IS NULL \
             AND claim_id>?2 ORDER BY claim_id",
        )?;
        let mut rows = statement.query(params![self.symbol, self.claim])?;
        while let Some(row) = rows.next()? {
            if *left == 0 {
                return Ok(true);
            }
            *left -= 1;
            ctx.charge(1)?;
            ctx.check_cancel()?;
            self.claim = row.get(0)?;
            let document: i64 = row.get(1)?;
            match self.document {
                Some((last, _)) if last == document => continue,
                Some((last, asked)) => {
                    if !asked {
                        self.ask(ctx, last)?;
                    }
                    self.ask(ctx, document)?;
                    self.document = Some((document, true));
                }
                None => self.document = Some((document, false)),
            }
            if self.supplied && self.missing {
                if crate::scip_raw::may_define_code(&self.symbol) {
                    ctx.row("split_names")?;
                    ctx.conn
                        .prepare_cached("INSERT INTO split_names VALUES(?1)")?
                        .execute([&self.symbol])?;
                }
                return Ok(false);
            }
        }
        Ok(false)
    }

    /// Whether `document` supplies a measured target for the current name.
    fn ask(&mut self, ctx: &JoinCtx<'_>, document: i64) -> Result<()> {
        ctx.charge(1)?;
        if exists(
            ctx.conn,
            "SELECT 1 FROM g_definitions INDEXED BY g_definitions_fitting \
             WHERE side=0 AND symbol=?1 AND local_doc=-1 AND owner_doc=?2 AND common_compatible=1 LIMIT 1",
            &[&self.symbol, &document],
        )? {
            self.supplied = true;
        } else {
            self.missing = true;
        }
        Ok(())
    }
}
