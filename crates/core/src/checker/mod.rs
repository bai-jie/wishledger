//! 类型检查：在沙箱的子进程里运行 tsrs（TypeScript 7 的 Rust 移植），
//! 再加几条编译器不管的检查（child.rs）：漏写 `await`、用了沙箱里没有的时钟和随机数、
//! 用了清单里没有的权限。
//!
//! 只用来尽早发现写错的代码，不是安全边界：运行时仍由沙箱和 broker 把关。

mod child;

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Mutex},
    time::Duration,
};

use serde::{Deserialize, Serialize};

use crate::{
    capability::{MAIL_LIST, for_apps},
    codegen,
    helper::Helper,
    manifest::{Manifest, Package, PermissionSpec},
    sandbox::{self, SandboxLimits, Stop},
    text::clip,
};

/// 内嵌的编译器、中文编码表的许可证，要随程序一起提供。升级 tsrs 时从 `tsrs_core` 的包里重新复制。
pub const LICENSES: &str = concat!(
    "本程序内嵌了 tsrs（TypeScript 的 Rust 移植，含微软的标准库声明），许可证如下。\n\n",
    include_str!("../../licenses/tsrs/LICENSE"),
    "\n\n",
    include_str!("../../licenses/tsrs/NOTICE"),
    "\n\n附带的“PDF 读取”里，一部分中文编码表整理自 Adobe 的 cmap-resources，许可证如下。\n\n",
    include_str!("../../licenses/adobe-cmap/LICENSE")
);

/// 内存上限。平常一共用约 15 MB，复杂的类型运算会多很多。
const MEMORY: usize = 384 << 20;
/// 平常不到 0.1 秒。嵌套几千层的代码会越来越慢，靠它中止。
const TIME: Duration = Duration::from_secs(10);

/// 交给子进程的内容。
#[derive(Serialize, Deserialize)]
pub(crate) struct CheckJob {
    source: String,
    declarations: String,
    /// 用到 main.ts 导出的函数的代码：类型不对就报错
    entry: String,
    /// 能力 → 权限名；不需要权限的为 null
    permissions: BTreeMap<String, Option<String>>,
}

/// child.rs 的输出。
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Output {
    problems: Vec<String>,
    /// 代码用到的权限
    used: BTreeSet<String>,
    /// 有用变量当能力名的请求，`used` 可能不全
    dynamic: bool,
    /// 写了像是界面里的图片的东西。取图的是系统，代码里没有请求
    pictures: bool,
    /// 编译器自己出错了，什么都没有查到
    crashed: Option<String>,
}

/// 类型检查的结果。
#[derive(Debug, Default)]
pub struct TypeCheck {
    pub problems: Vec<String>,
    /// 清单里写了、代码里没有用到的权限
    pub unused_permissions: Vec<String>,
    /// 清单里写了、没看到代码用到，但代码的写法让人没法确定的权限
    pub unclear_permissions: Vec<String>,
    /// 编译器自己出错，没有查成。这不是代码的错，只能靠例子
    pub crashed: Option<String>,
}

/// 清单要求导出什么，就用一下什么。
fn entry(m: &Manifest) -> String {
    let mut out = String::new();
    if !m.triggers.is_empty() || !m.provides.is_empty() {
        out += "import main from \"./main\";\nconst actor: Actor = main;\nvoid actor;\n";
    }
    if m.ui.is_some() {
        out += "import { view, act } from \"./main\";\n\
                const ui: [ViewFunction, ActFunction] = [view, act];\nvoid ui;\n";
    }
    out
}

/// 检查一个 actor 的源码。`Err` 表示检查本身没有做成。
pub fn check(
    helper: Option<&Helper>,
    package: &Package,
    source: &str,
    stop: Stop,
) -> Result<TypeCheck, String> {
    let manifest = &package.manifest;
    let job = CheckJob {
        source: source.into(),
        declarations: codegen::typescript_for(package),
        entry: entry(manifest),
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
    if out.crashed.is_some() {
        return Ok(TypeCheck {
            crashed: out.crashed,
            ..Default::default()
        });
    }
    let llm = crate::capability::LLM.to_string();
    let declared: Vec<&String> = manifest
        .permissions
        .iter()
        .filter(|(_, s)| **s != PermissionSpec::Switch(false))
        .map(|(k, _)| k)
        .chain((!manifest.llm_uses.is_empty()).then_some(&llm))
        .collect();
    let mut problems: Vec<String> = out.problems.iter().map(|p| clip(p, 2000)).collect();
    for u in out.used.iter().filter(|u| !declared.contains(u)) {
        problems.push(match **u == llm {
            true => "用到了 llm.ask，但清单里没有写 llm_uses".into(),
            false => format!("用到了 {}，但清单里没有这项权限", clip(u, 200)),
        });
    }
    // 看新文件要写 `fs.list`，看新邮件要写 `mail.list`，代码里不一定自己列
    let triggers = &manifest.triggers;
    let watches = |key: &str| match key {
        "fs.list" => triggers.iter().any(|t| t.folder.is_some()),
        MAIL_LIST => triggers.iter().any(|t| t.mailbox.is_some()),
        _ => false,
    };
    let unused: Vec<String> = declared
        .into_iter()
        .filter(|d| !watches(d))
        .filter(|d| !(manifest.ui.is_some() && out.pictures && *d == "fs.read_image"))
        .filter(|d| problems.is_empty() && !out.used.contains(d.as_str()))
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
        crashed: None,
    })
}

/// 子进程里的一侧，已经放弃了系统权限。返回 JSON 文字。
pub(crate) fn run(job: &CheckJob) -> Result<String, String> {
    // 编译器自己出错时会 panic。原因要带出去，不然在手机上出错时没法查；里面可能有代码里的字
    let why = Arc::new(Mutex::new(String::new()));
    let keep = why.clone();
    std::panic::set_hook(Box::new(move |p| {
        let text = p.payload_as_str().unwrap_or_default();
        let line = text.lines().next().unwrap_or_default();
        let place = p.location().map(|l| {
            let file = l.file().rsplit('/').next().unwrap_or_default();
            format!("（{file}:{}）", l.line())
        });
        if let Ok(mut why) = keep.lock() {
            *why = format!("{}{}", clip(line, 200), place.unwrap_or_default());
        }
    }));
    let out = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| child::check(job)));
    let out = out.unwrap_or_else(|_| {
        Ok(Output {
            problems: vec![],
            used: BTreeSet::new(),
            dynamic: false,
            pictures: false,
            crashed: Some(why.lock().map(|w| w.clone()).unwrap_or_default()),
        })
    })?;
    serde_json::to_string(&out).map_err(|e| e.to_string())
}

// 内存上限只在 Linux 上可靠
#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    /// 内存用尽时马上失败，不会空转到超时。
    #[test]
    fn running_out_of_memory_ends_at_once() {
        let job = CheckJob {
            source: format!("export default [{}];", "1,".repeat(4 << 20)),
            declarations: String::new(),
            entry: String::new(),
            permissions: BTreeMap::new(),
        };
        let limits = SandboxLimits {
            memory: 0,
            message_bytes: 1 << 20,
        };
        let helper = Helper::current().unwrap();
        let time = Duration::from_secs(60);
        let e = sandbox::check_types(Some(&helper), job, &limits, time, &|| None).unwrap_err();
        assert!(e.contains("意外退出（信号"), "{e}");
    }
}
