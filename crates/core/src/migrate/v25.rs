//! 24 → 25。

use rusqlite::Transaction;

use crate::ledger::DbResult;

/// 存着的大多不用改：密钥的 `address`、待启用版本的 `sends`、规则和清单的 `limits`、对话都是新加的，没有就是没有。
///
/// 还没确认的计划里有往网站提交的，去掉，要重新预演：那时没有核对过限定、没记算在哪一次运行里，
/// 留着的话确认时会跳过这几条，却照样启用。
pub(super) fn up(tx: &Transaction) -> DbResult<()> {
    tx.execute(
        "DELETE FROM plans WHERE status = 'ready' AND EXISTS(
           SELECT 1 FROM json_each(body, '$.items') WHERE json_extract(value, '$.capability') = 'net.send')",
        [],
    )?;
    Ok(())
}
