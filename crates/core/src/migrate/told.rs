//! 升级数据时告诉外壳的：到哪一步了。这时界面还用不了，由外壳自己画一页（安卓版的 `Cover.kt`，
//! 桌面版的 `pages.rs`）。

use rusqlite::Connection;
use serde::Serialize;

/// 每到一步说一次。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Upgrading {
    #[serde(flatten)]
    pub stage: Stage,
    /// 上一次中途停了，这次从头再来
    pub again: bool,
    pub look: Look,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "stage", rename_all = "snake_case")]
pub enum Stage {
    /// 看空间够不够，做备份
    Backup,
    /// 换成新的格式
    Convert,
    /// 核对什么都没有少
    Check,
    /// 升好了，正在打开
    Open,
    /// 没有成功，数据没有动；接着就退出
    Failed { why: String },
}

/// 用户选的外观里，那一页用得上的两样。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct Look {
    /// 用户定了深色或浅色；没有就跟随系统
    pub dark: Option<bool>,
    /// 用户关掉了特效：没有光，不动
    pub plain: bool,
}

/// 从旧格式的账本里读，读不出来就当没有选过。
pub(super) fn look(conn: &Connection) -> Look {
    // 正在试用的先算，没有就是保留下来的
    let sql = "SELECT json_extract(l.body, '$.look.mode'), json_extract(l.body, '$.look.effects')
         FROM config c JOIN looks l
           ON l.id = coalesce(json_extract(c.value, '$.trying[0]'), json_extract(c.value, '$.kept'))
         WHERE c.key = 'look'";
    let read = conn.query_row(sql, [], |r| {
        Ok((
            r.get::<_, Option<String>>(0)?,
            r.get::<_, Option<String>>(1)?,
        ))
    });
    let (mode, effects) = read.unwrap_or_default();
    Look {
        dark: match mode.as_deref() {
            Some("dark") => Some(true),
            Some("light") => Some(false),
            _ => None,
        },
        plain: effects.as_deref() == Some("off"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn takes_what_the_user_chose() {
        let c = Connection::open_in_memory().unwrap();
        assert_eq!(look(&c), Look::default());
        c.execute_batch(
            r#"CREATE TABLE config(key TEXT, value TEXT); CREATE TABLE looks(id INTEGER, body TEXT);
               INSERT INTO looks VALUES(1, '{"look":{"mode":"dark","effects":"soft"}}'),
                 (2, '{"look":{"mode":"light","effects":"off"}}'), (3, '乱的');"#,
        )
        .unwrap();
        let with = |v: &str| {
            c.execute("DELETE FROM config", []).unwrap();
            c.execute("INSERT INTO config VALUES('look', ?1)", [v])
                .unwrap();
            look(&c)
        };
        let (dark, light) = (Some(true), Some(false));
        assert_eq!(
            with(r#"{"kept":1,"trying":null}"#),
            Look { dark, plain: false }
        );
        let trying = with(r#"{"kept":1,"trying":[2,5]}"#);
        assert_eq!(
            trying,
            Look {
                dark: light,
                plain: true
            }
        );
        for bad in ["乱的", r#"{"kept":3}"#, r#"{"kept":9}"#, "{}"] {
            assert_eq!(with(bad), Look::default(), "{bad}");
        }
    }

    /// 外壳照这个写法认。
    #[test]
    fn the_shells_read_this() {
        let say = |stage| {
            let look = Look {
                dark: Some(true),
                plain: false,
            };
            serde_json::to_string(&Upgrading {
                stage,
                again: true,
                look,
            })
            .unwrap()
        };
        let rest = r#""again":true,"look":{"dark":true,"plain":false}}"#;
        assert_eq!(say(Stage::Backup), format!(r#"{{"stage":"backup",{rest}"#));
        let failed = say(Stage::Failed {
            why: "满了".into()
        });
        assert_eq!(failed, format!(r#"{{"stage":"failed","why":"满了",{rest}"#));
    }
}
