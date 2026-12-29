//! `wishledger contracts add`：把一份约定放进应用目录，并写好类型声明。

use std::{fmt::Write, io::IsTerminal, path::Path};

use wishledger_core::{
    Command, Response,
    codegen::typescript_contracts,
    contract::FoundContract,
    contract_file::{self, Catalog, ContractFile, DIR, NAME_RULE, is_versioned},
};

use crate::{
    Client, UNEXPECTED,
    show::{clean, esc},
    terminal,
};

/// 声明写在哪里：`contracts/` 里不是 .json 的不会当成约定。
const TYPES: &str = "types.d.ts";

pub struct Add<'a> {
    pub dir: &'a Path,
    pub name: &'a str,
    /// 选哪一份：校验和的开头
    pub pick: Option<&'a str>,
}

impl Add<'_> {
    pub fn run(&self, client: &Client) -> Result<String, String> {
        let (dir, name) = (self.dir, self.name);
        if !is_versioned(name) {
            return Err(format!("名字 {name:?} 不合格：{NAME_RULE}"));
        }
        if !dir.join("manifest.json").is_file() {
            return Err(format!(
                "{} 不是应用目录：没有 manifest.json",
                dir.display()
            ));
        }
        let have = contract_file::read_dir(dir)?.remove(name);
        let ours = Catalog::bundled()
            .get(name)
            .filter(|a| self.fits(&a.sha256));
        let file = match (ours, &have) {
            (Some(a), _) => a.file.clone(),
            // 自己写的：只重写声明
            (None, Some(f)) if self.pick.is_none() => f.clone(),
            _ => self.choose(client)?,
        };
        file.check(name)?;
        let path = dir.join(DIR).join(format!("{name}.json"));
        if have.as_ref().is_some_and(|h| *h != file) {
            return Err(format!(
                "{} 已经有了，而且内容不同；要换的话先删掉它",
                path.display()
            ));
        }
        let failed = |e: std::io::Error| format!("写不了 {}：{e}", path.display());
        std::fs::create_dir_all(dir.join(DIR)).map_err(failed)?;
        if have.is_none() {
            let text = serde_json::to_string_pretty(&file).map_err(|e| e.to_string())?;
            std::fs::write(&path, text + "\n").map_err(failed)?;
        }
        let all = contract_file::read_dir(dir)?;
        let types = dir.join(DIR).join(TYPES);
        std::fs::write(&types, typescript_contracts(all.values()))
            .map_err(|e| format!("写不了 {}：{e}", types.display()))?;
        Ok(clean(&format!(
            "{}：{}（{name}，校验和 {}）\n类型声明：{}，和 wishledger types 的输出一起用\n还要在 manifest.json 的 permissions（请求它）或 provides（实现它）里写上 {name}",
            if have.is_some() {
                "已经有了"
            } else {
                "放好了"
            },
            esc(&file.title),
            &file.sha256()[..12],
            types.display(),
        )))
    }

    fn fits(&self, sha256: &str) -> bool {
        self.pick.is_none_or(|p| sha256.starts_with(p))
    }

    fn choose(&self, c: &Client) -> Result<ContractFile, String> {
        let name = self.name;
        let found = c.run(Command::FindContracts { name: name.into() })?;
        let Response::FoundContracts(mut all) = found else {
            return Err(UNEXPECTED.into());
        };
        all.retain(|f| self.fits(&f.sha256));
        match all.len() {
            0 => Err(format!(
                "没有找到 {name}：wishledger 没有定它，装着的应用也没有用到它。可以自己写一份，放在 {}",
                self.dir.join(DIR).join(format!("{name}.json")).display()
            )),
            1 => Ok(all.remove(0).file),
            _ => {
                let text = clean(&list(name, &all));
                if !std::io::stdin().is_terminal() {
                    return Err(format!("{text}\n加上 --pick 和校验和的开头，选一份"));
                }
                let n = terminal::ask(&text, "用哪一份？写编号：", &|| false);
                let n = n.and_then(|n| n.parse::<usize>().ok());
                (n.and_then(|n| n.checked_sub(1)))
                    .filter(|i| *i < all.len())
                    .map(|i| all.swap_remove(i).file)
                    .ok_or("没有选，什么都没有写".into())
            }
        }
    }
}

fn list(name: &str, all: &[FoundContract]) -> String {
    let mut out = format!("有 {} 份内容不同的 {name}：", all.len());
    for (i, f) in all.iter().enumerate() {
        let by = if f.ours {
            "wishledger 定的"
        } else {
            "应用自己定的"
        };
        let _ = write!(
            out,
            "\n  {}. {}（{by}，校验和 {}）",
            i + 1,
            esc(&f.file.title),
            &f.sha256[..12]
        );
        for (what, who) in [("实现它的", &f.implemented_by), ("用它的", &f.used_by)] {
            if !who.is_empty() {
                let _ = write!(out, "\n     {what}：{}", esc(&who.join("、")));
            }
        }
    }
    out
}
