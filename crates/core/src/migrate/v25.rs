//! 24 → 25。

use rusqlite::Transaction;

use crate::ledger::DbResult;

/// 存着的都不用改。
pub(super) fn up(_: &Transaction) -> DbResult<()> {
    Ok(())
}
