//! 在要权限的卡上填这一组要用的设置。
//!
//! - 只能填这一组用到、别的都用不到、还没填的几项；别的要到设置里改。
//! - 填到一半的只在内存里（`Approvals::filling`）：关掉卡、超时、选“不给”，什么都不留下，也不记账。
//! - 每填一次，照新的设置重新算这一组管到哪里，重画卡片，换一个标识；批准的必须是最后看到的那一份。
//! - 选了“给它”，设置、新密钥和给权限一起存，要么都有，要么都没有。
//! - 应用刚才的请求是照没填时写的，不会做：要用户再点一次，那时照常问。

use std::collections::{BTreeMap, BTreeSet};

use crate::{
    asking::PendingApproval,
    command::{CommandError, CommandErrorCode, CommandResult},
    core::{Core, find_app},
    manifest::{Config, Manifest, SettingKind},
    optional::{self, FillField, Group, OptionalOffer},
    review::Secrets,
    secrets::{DraftSecret, SecretValue, number},
};

/// 一张卡上填到了哪里。
#[derive(Clone)]
pub struct Draft {
    /// 开始填时在用的版本和设置
    base: Config,
    config: Config,
    /// 新填的密钥：起好的名字 → 要存的
    secrets: BTreeMap<String, DraftSecret>,
    /// 卡上有哪几项
    keys: Vec<String>,
    /// 一开始没填的，给用户看的标题
    pub(crate) unset: Vec<String>,
}

impl Draft {
    fn specs(&self) -> Secrets {
        let one = |(id, d): (&String, &DraftSecret)| (id.clone(), d.spec.clone());
        self.secrets.iter().map(one).collect()
    }
}

fn invalid(m: impl Into<String>) -> CommandError {
    CommandError::new(CommandErrorCode::Invalid, m)
}

fn stale() -> CommandError {
    CommandError::new(
        CommandErrorCode::Stale,
        "它的设置或要的权限刚刚变了，什么都没有存，请重新看",
    )
}

/// 这一组没填的设置，能不能都在卡上填：别的权限也用着的不能，那会一起变大。
pub(crate) fn can_fill(
    m: &Manifest,
    settings: &BTreeMap<String, String>,
    name: &str,
) -> Option<Vec<String>> {
    let mine = optional::unset_keys(m, settings, name);
    let mut others = BTreeSet::new();
    for other in m.optional.keys().filter(|n| *n != name) {
        others.extend(optional::unset_keys(m, settings, other));
    }
    let only = optional::only_optional(m, settings);
    let fits = |k: &String| only.contains(k) && !others.contains(k);
    (!mine.is_empty() && mine.iter().all(fits)).then_some(mine)
}

impl Core {
    pub(crate) fn start_filling(&self, app: &str, name: &str) -> Result<Draft, String> {
        let row = self.app(app).map_err(|e| e.to_string())?;
        let config = row.and_then(|a| a.active).ok_or("应用没有启用")?;
        let a = self.load_with(app, &config, true)?;
        let keys = can_fill(&a.manifest, &config.settings, name).ok_or("它的设置刚刚变了")?;
        Ok(Draft {
            unset: optional::unset(&a.manifest, &config.settings, name),
            base: config.clone(),
            config,
            secrets: BTreeMap::new(),
            keys,
        })
    }

    /// 照填到现在的样子，这张卡上写什么。
    pub(crate) fn offer_draft(
        &self,
        app: &str,
        g: &Group,
        d: &Draft,
    ) -> Result<OptionalOffer, String> {
        let looked = self.look_at_with(app, &d.config, None, d.specs())?;
        let (p, _) = (self
            .package(app, d.config.version)
            .map_err(|e| e.to_string())?)
        .ok_or("没有这个版本")?;
        let mut items = looked.review.items;
        items.retain(|e| e.optional.as_ref() == Some(&g.name));
        // 说的是和正在用的版本比，这里用不着
        items.iter_mut().for_each(|e| e.other_scope = None);
        let field = |k: &String| {
            let value = d.config.settings.get(k).cloned();
            Some(FillField {
                key: k.clone(),
                spec: p.manifest.settings.get(k)?.clone(),
                new_secret: value.as_ref().is_some_and(|v| d.secrets.contains_key(v)),
                value,
            })
        };
        Ok(OptionalOffer {
            name: g.name.clone(),
            title: g.title.clone(),
            items,
            fill: d.keys.iter().filter_map(field).collect(),
        })
    }

    /// 用户在卡上填了几项：什么都不存，返回重画过的卡。
    pub(crate) fn fill_optional(
        &self,
        id: i64,
        digest: &str,
        values: BTreeMap<String, String>,
        secrets: BTreeMap<String, SecretValue>,
    ) -> CommandResult<PendingApproval> {
        let mut p = self.asked_now(id, digest)?;
        let offer = (p.optional.clone()).filter(|o| !o.fill.is_empty());
        let offer = offer.ok_or_else(|| invalid("这张卡上没有要填的设置"))?;
        let mut d = {
            let all = self.approvals.filling.lock().unwrap();
            all.get(&id).ok_or_else(stale)?.clone()
        };
        let (package, _) = (self.package(&p.app, d.base.version)?).ok_or_else(stale)?;
        let m = &package.manifest;
        let known = values.keys().chain(secrets.keys());
        if let Some(k) = known.into_iter().find(|k| !d.keys.contains(k)) {
            return Err(invalid(format!("这张卡上不能填 {k}：只能填这一组要用的")));
        }
        for (k, v) in values {
            // 上一次在这张卡上填的新密钥
            let v = match d.secrets.contains_key(&v) && m.settings[&k].kind == SettingKind::Secret {
                true => v,
                false => self.checked_setting(m, &k, v)?,
            };
            match v.trim().is_empty() {
                true => d.config.settings.remove(&k),
                false => d.config.settings.insert(k, v),
            };
        }
        for (k, v) in secrets {
            let spec = &m.settings[&k];
            if spec.kind != SettingKind::Secret {
                return Err(invalid(format!("“{}”不是密钥", spec.title)));
            }
            // 换掉这一项以前填的
            if let Some(old) = d.config.settings.remove(&k) {
                d.secrets.remove(&old);
            }
            let taken: Vec<_> = d.secrets.keys().collect();
            let (id, one) = self.draft_secret(spec, v, &taken)?;
            d.secrets.insert(id.clone(), one);
            d.config.settings.insert(k, id);
        }
        // 改选了别的，刚填的就不要了
        let used: BTreeSet<_> = d.config.settings.values().cloned().collect();
        d.secrets.retain(|id, _| used.contains(id));
        m.effective_permissions(&d.config.settings, true)
            .map_err(invalid)?;
        let g = Group {
            name: offer.name,
            title: offer.title,
            switch: None,
            on: false,
        };
        p.optional = Some(self.offer_draft(&p.app, &g, &d).map_err(invalid)?);
        self.redraw_asked(digest, p, d)
    }

    /// 批准了：设置、新密钥、给权限一起存。`digest`：他看到的那一份。
    pub(crate) fn save_filled(&self, id: i64, digest: &str) -> CommandResult<Option<String>> {
        let p = self.asked_now(id, digest)?;
        let offer = p.optional.ok_or_else(stale)?;
        let d = {
            let all = self.approvals.filling.lock().unwrap();
            all.get(&id).ok_or_else(stale)?.clone()
        };
        let app = &p.app;
        let loaded = self.load_with(app, &d.config, true).map_err(invalid)?;
        let m = &loaded.manifest;
        let unset = optional::unset(m, &d.config.settings, &offer.name);
        if !unset.is_empty() {
            return Err(invalid(format!("还没有填：{}", unset.join("、"))));
        }
        let g = Group {
            name: offer.name.clone(),
            title: offer.title.clone(),
            switch: None,
            on: false,
        };
        // 看的时候的规则、密钥、版本，现在还要一样
        if self.offer_draft(app, &g, &d).map_err(invalid)? != offer {
            return Err(stale());
        }
        let mut specs = self.secret_specs()?;
        specs.extend(d.specs());
        let mut items = m.items(&d.config.settings);
        number(&mut items, &specs);
        let filled: Vec<_> = (d.keys.iter())
            .filter_map(|k| Some((k.clone(), d.config.settings.get(k)?.clone())))
            .collect();
        let now = self.now();
        let (done, notice) = self.save_drafts(&d.secrets, |tx| {
            let Some(mut a) = find_app(tx, app)?.filter(|a| a.active.as_ref() == Some(&d.base))
            else {
                return Ok(false);
            };
            a.active = Some(d.config.clone());
            // 待启用的版本里同样的几项还空着的，一起填上，免得启用时又没有了
            if let Some(p) = &mut a.pending {
                let new = crate::core::package_in(tx, app, p.config.version)?;
                for (k, v) in &filled {
                    let same = (new.as_ref())
                        .is_some_and(|(n, _)| n.manifest.settings.get(k) == m.settings.get(k));
                    if same && p.config.settings.get(k).is_none_or(String::is_empty) {
                        p.config.settings.insert(k.clone(), v.clone());
                    }
                }
            }
            if a.pending.as_ref().map(|p| &p.config) == a.active.as_ref() {
                a.pending = None;
            }
            crate::core::save_app(tx, &a)?;
            optional::give(tx, app, &offer.name, &items, now)?;
            self.fault_point("filled");
            Ok(true)
        })?;
        match done {
            true => Ok(notice),
            false => Err(stale()),
        }
    }
}
