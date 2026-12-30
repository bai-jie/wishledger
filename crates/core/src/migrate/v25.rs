//! 24 → 25。

use rusqlite::Transaction;

use crate::ledger::DbResult;

/// 存着的都不用改：密钥的 `address`、待启用版本的 `sends`、对话都是新加的，没有就是没有。
pub(super) fn up(_: &Transaction) -> DbResult<()> {
    Ok(())
}
