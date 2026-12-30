//! 画布：应用自己画的一块。代码是 `main.ts` 里导出的一个对象，在网页的 Worker 里跑，用和沙箱
//! 同一份 WASM 引擎：没有网页、网络、能力，只收发文字。它只交出“有哪些图形、怎么画”的单子，
//! 由我们的 `web/assets/canvas.js` 逐项检查后画，动画、拖动也由那里算；没有回应就拆掉。
//! 用户做了什么，从 `app_act` 走，和点按钮一样。
//!
//! 这里：把代码交给网页；启用前在没有浏览器的沙箱里试一遍（canvas_js/check.js）。

use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    command::{CommandError, CommandErrorCode, CommandResult},
    core::Core,
    helper::Helper,
    manifest::Touch,
    sandbox::{self, Budget, SandboxLimits, Stop, Stopped},
    ui::view::{Action, Placed},
};

const PRELUDE: &str = include_str!("canvas_js/prelude.js");
const CHECK: &str = include_str!("canvas_js/check.js");

/// 和 canvas.js 里的一样。
const MAX_NODES: usize = 1000;
const MAX_COMMANDS: usize = 20_000;
const MAX_HEIGHT: usize = 4000;
const MAX_BATCH: usize = 1 << 20;
/// 一共画几处图片。
const MAX_IMAGES: usize = 300;
/// 一次交出几个声音，和 sound.js 里的一样。
const MAX_SOUNDS: usize = 16;

/// 例子里试哪几种宽度，第一个是手机。
const WIDTHS: [u32; 2] = [340, 900];

pub(crate) fn prelude() -> String {
    format!("{}\n{PRELUDE}", sandbox::engine::prelude())
}

pub(crate) fn prelude_to_check() -> String {
    format!("{}\n{CHECK}", prelude())
}

/// 试一遍的结果。
#[derive(Debug, Default, Deserialize)]
pub(crate) struct Looked {
    pub problems: Vec<String>,
    /// 发出的操作
    #[serde(default)]
    sends: Vec<(String, Value)>,
    /// 画出来的字
    pub texts: Vec<String>,
    /// 能点的图形
    pub taps: Vec<String>,
    /// 有能拖的时：拖哪个，和离它最远的一个
    pub far: Vec<String>,
}

impl Looked {
    pub fn sends(&self) -> Vec<Action> {
        let one = |(name, data): &(String, Value)| Action {
            name: name.clone(),
            data: data.clone(),
        };
        self.sends.iter().map(one).collect()
    }
}

/// 一块画布得到过的数据，和之后在上面做的。
#[derive(Debug, Clone, Serialize)]
pub(crate) struct Played {
    #[serde(skip)]
    pub name: String,
    pub data: Value,
    pub touches: Vec<Touch>,
}

/// 要试的一块画布。
pub(crate) struct Canvas<'a> {
    pub on: &'a Placed<'a>,
    /// 界面开着以来做过的
    pub past: Vec<&'a Played>,
    /// 现在的毫秒数
    pub now: i64,
}

/// 摆出来，照 `touches` 做一遍。
pub(crate) fn look(
    helper: Option<&Helper>,
    code: &str,
    c: &Canvas,
    touches: &[Touch],
    time: Duration,
    limits: &SandboxLimits,
    stop: Stop,
) -> Result<Looked, Stopped> {
    let job = json!({
        "data": c.on.data,
        "images": c.on.images,
        "zoom": c.on.zoom,
        "sound": c.on.sound,
        "past": c.past,
        "now": c.now,
        "widths": WIDTHS,
        "touches": touches,
        "limits": {"nodes": MAX_NODES, "commands": MAX_COMMANDS, "height": MAX_HEIGHT, "batch": MAX_BATCH, "images": MAX_IMAGES, "sounds": MAX_SOUNDS},
    });
    let budget = Budget::new(time);
    let v = sandbox::try_canvas(helper, code, c.on.name, job, &budget, limits, stop)?;
    serde_json::from_value(v)
        .map_err(|e| Stopped::new(sandbox::StoppedBy::App, format!("画布的结果看不懂：{e}")))
}

impl Core {
    /// 应用的代码，交给网页里的画布跑。和 `app_view` 看的是同一个版本。
    pub(crate) fn app_canvas(
        &self,
        app: &str,
        version: u32,
        preview: bool,
    ) -> CommandResult<String> {
        let loaded = self.shown_version(app, preview)?;
        if loaded.config.version != version {
            return Err(CommandError::new(
                CommandErrorCode::Stale,
                "应用已更新，界面可能变了",
            ));
        }
        Ok(loaded.code.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::view::MAX_ZOOM;

    /// 网页里的上限和检查时用的要一样。
    #[test]
    fn limits_match_the_page() {
        let js = include_str!("../web/assets/canvas.js");
        let want = format!(
            "const MAX = {{ nodes: {MAX_NODES}, commands: {MAX_COMMANDS}, height: {MAX_HEIGHT}, batch: {MAX_BATCH}, images: {MAX_IMAGES}, zoom: {MAX_ZOOM},"
        );
        assert!(js.contains(&want), "{want}");
        let js = include_str!("../web/assets/sound.js");
        assert!(js.contains(&format!("const SOUNDS = {MAX_SOUNDS};")));
    }
}
