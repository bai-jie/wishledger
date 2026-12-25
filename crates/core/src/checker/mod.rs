//! 类型检查：在沙箱的子进程里运行内嵌的 TypeScript 编译器（来源见 vendor/typescript/README.md），
//! 再加几条编译器不管的检查（check.js）：漏写 `await`、用了沙箱里没有的时钟和随机数、
//! 用了清单里没有的权限。
//!
//! 只用来尽早发现写错的代码，不是安全边界：运行时仍由沙箱和 broker 把关。

use std::{collections::BTreeMap, time::Duration};

use rquickjs::{CatchResultExt, Context, Function, Runtime};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::{
    capability::for_apps,
    codegen,
    helper::Helper,
    manifest::{Manifest, PermissionSpec},
    sandbox::{self, SandboxLimits, Stop},
    text::clip,
};

static BUNDLE: &[u8] = include_bytes!("../../vendor/typescript/bundle.json.zz");
/// 内嵌的编译器的许可证，要随程序一起提供。
pub const LICENSES: &str = concat!(
    "本程序内嵌了 TypeScript 6.0.3（微软），许可证如下。\n\n",
    include_str!("../../vendor/typescript/LICENSE.txt"),
    "\n\n",
    include_str!("../../vendor/typescript/ThirdPartyNoticeText.txt")
);

/// 引擎的内存上限。平常一共用约 75 MB。
const MEMORY: usize = 384 << 20;
/// 平常 3 秒左右；机器很忙时会慢几倍。
const TIME: Duration = Duration::from_secs(60);
/// JS 的栈：编译器是递归的。要比线程的栈（64 MB）小。
const STACK: usize = 40 << 20;

/// 交给子进程的内容。
#[derive(Serialize, Deserialize)]
pub(crate) struct CheckJob {
    source: String,
    declarations: String,
    /// 能力 → 权限名；不需要权限的为 null
    permissions: BTreeMap<String, Option<String>>,
}

/// check.js 的输出。
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Output {
    problems: Vec<String>,
    /// 代码用到的权限
    used: Vec<String>,
    /// 有用变量当能力名的请求，`used` 可能不全
    dynamic: bool,
}

/// 类型检查的结果。
#[derive(Debug, Default)]
pub struct TypeCheck {
    pub problems: Vec<String>,
    /// 清单里写了、代码里没有用到的权限
    pub unused_permissions: Vec<String>,
    /// 清单里写了、没看到代码用到，但代码的写法让人没法确定的权限
    pub unclear_permissions: Vec<String>,
}

/// 检查一个 actor 的源码。`Err` 表示检查本身没有做成。
pub fn check(
    helper: Option<&Helper>,
    manifest: &Manifest,
    source: &str,
    stop: Stop,
) -> Result<TypeCheck, String> {
    let job = CheckJob {
        source: source.into(),
        declarations: codegen::typescript_for(manifest),
        permissions: for_apps()
            .map(|c| {
                // 不用写进清单的能力（时间、随机数）
                let need = crate::capability::permission_scope(c.permission).is_some();
                (c.name.into(), need.then(|| c.permission.into()))
            })
            .collect(),
    };
    let limits = SandboxLimits {
        memory: MEMORY,
        message_bytes: 1 << 20,
    };
    let out = sandbox::check_types(helper, job, &limits, TIME, stop)
        .map_err(|e| format!("类型检查没有做成：{e}"))?;
    let out: Output =
        serde_json::from_value(out).map_err(|e| format!("类型检查的结果看不懂：{e}"))?;
    let declared: Vec<&String> = manifest
        .permissions
        .iter()
        .filter(|(_, s)| **s != PermissionSpec::Switch(false))
        .map(|(k, _)| k)
        .collect();
    let mut problems: Vec<String> = out.problems.iter().map(|p| clip(p, 2000)).collect();
    for u in out.used.iter().filter(|u| !declared.contains(u)) {
        problems.push(format!("用到了 {}，但清单里没有这项权限", clip(u, 200)));
    }
    let unused: Vec<String> = declared
        .into_iter()
        .filter(|d| problems.is_empty() && !out.used.contains(d))
        .cloned()
        .collect();
    let (unclear_permissions, unused_permissions) = match out.dynamic {
        true => (unused, vec![]),
        false => (vec![], unused),
    };
    Ok(TypeCheck {
        problems,
        unused_permissions,
        unclear_permissions,
    })
}

/// 子进程里的一侧，已经放弃了系统权限。返回 JSON 文字。
pub(crate) fn run(job: CheckJob, memory: usize) -> Result<String, String> {
    let mut files = bundle()?;
    let compiler = files.remove("typescript.js").ok_or("缺少编译器")?;
    let input = json!({
        "source": job.source,
        "declarations": job.declarations,
        "permissions": job.permissions,
        "libs": files,
    })
    .to_string();
    drop(files);
    let rt = Runtime::new().map_err(|e| e.to_string())?;
    rt.set_memory_limit(memory);
    rt.set_max_stack_size(STACK);
    // 用完就退出，少收几次垃圾
    rt.set_gc_threshold(32 << 20);
    let ctx = Context::full(&rt).map_err(|e| e.to_string())?;
    ctx.with(|ctx| {
        let run = || {
            ctx.eval::<(), _>(compiler)?;
            ctx.eval::<(), _>(include_str!("check.js"))?;
            let f: Function = ctx.globals().get("__check")?;
            f.call::<_, String>((input,))
        };
        run().catch(&ctx).map_err(|e| {
            let e = e.to_string();
            match e {
                e if e.contains("out of memory") => "超过内存上限".into(),
                e if e.contains("call stack") => "代码嵌套太深".into(),
                e => clip(&e, 1000),
            }
        })
    })
}

fn bundle() -> Result<BTreeMap<String, String>, String> {
    let text = miniz_oxide::inflate::decompress_to_vec_zlib_with_limit(BUNDLE, 32 << 20)
        .map_err(|e| format!("内嵌的编译器解不开：{e}"))?;
    serde_json::from_slice(&text).map_err(|e| format!("内嵌的编译器解不开：{e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 打包的内容和 README 里记的一致。
    #[test]
    fn bundle_is_the_recorded_one() {
        let hash = crate::builtin::changes::sha256(BUNDLE);
        assert!(include_str!("../../vendor/typescript/README.md").contains(&hash));
        let files = bundle().unwrap();
        assert!(files["typescript.js"].contains("version = \"6.0.3\""));
        assert!(LICENSES.contains("Apache License"));
    }
}
