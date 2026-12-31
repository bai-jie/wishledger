//! 25 → 26。

use rusqlite::Transaction;

use crate::ledger::DbResult;

/// 什么都不用改：期限、“只在操作时”、读取网页的限定都是新加的，没有就是没有。
/// 以前选的“允许”照旧是一直、不分什么时候，和用户那时看到的一样。
pub(super) fn up(_: &Transaction) -> DbResult<()> {
    Ok(())
}
