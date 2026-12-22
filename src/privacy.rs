//! 隐私上传授权（0.5.0 基础版）。
//!
//! 默认保护：本地工具/输入法等不应联网的应用出现后台外部长连接时，
//! 先阻断，再让用户选择“否/拦截”或“是/允许”。本模块只负责状态机与规则，
//! WFP 操作由 service 执行。

use crate::i18n::tr;
use crate::model::{AppNet, ConsentPrompt, Snapshot};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

#[derive(Clone, Debug)]
pub enum PrivacyAction {
    Block {
        key: String,
        pids: Vec<i32>,
        why: String,
    },
    Unblock {
        key: String,
    },
    Log {
        what: String,
        target: String,
        detail: String,
    },
}

#[derive(Default, Serialize, Deserialize)]
struct RulesFile {
    #[serde(default)]
    version: u32,
    #[serde(default)]
    allow: Vec<String>,
    #[serde(default)]
    deny: Vec<String>,
}

struct Watch {
    first_seen: u64,
}

pub struct PrivacyGuard {
    rules_path: PathBuf,
    allow: HashSet<String>,
    deny: HashSet<String>,
    pending: Option<ConsentPrompt>,
    prompt_created_at: u64,
    next_id: u64,
    watch: HashMap<String, Watch>,
    min_duration: u64,
    decision_timeout: u64,
}

impl PrivacyGuard {
    pub fn new(data_dir: PathBuf) -> Self {
        let fast = std::env::var("FWMON_QA_PRIVACY_FAST").ok().as_deref() == Some("1");
        let rules_path = data_dir.join("privacy_rules.json");
        let file: RulesFile = std::fs::read_to_string(&rules_path)
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default();
        Self {
            rules_path,
            allow: file.allow.into_iter().collect(),
            deny: file.deny.into_iter().collect(),
            pending: None,
            prompt_created_at: 0,
            next_id: (crate::model::now_unix() % 1_000_000) + 1,
            watch: HashMap::new(),
            min_duration: if fast { 5 } else { 30 },
            decision_timeout: if fast { 12 } else { 30 },
        }
    }

    pub fn pending(&self) -> Option<&ConsentPrompt> {
        self.pending.as_ref()
    }

    pub fn rules(&self) -> Vec<crate::model::PrivacyRule> {
        let mut out: Vec<crate::model::PrivacyRule> = self
            .allow
            .iter()
            .map(|app| crate::model::PrivacyRule { app: app.clone(), allow: true })
            .chain(
                self.deny
                    .iter()
                    .map(|app| crate::model::PrivacyRule { app: app.clone(), allow: false }),
            )
            .collect();
        out.sort_by(|a, b| a.app.cmp(&b.app));
        out
    }

    pub fn set_rule(&mut self, app: &str, allow: Option<bool>) {
        self.allow.remove(app);
        self.deny.remove(app);
        match allow {
            Some(true) => {
                self.allow.insert(app.to_string());
            }
            Some(false) => {
                self.deny.insert(app.to_string());
            }
            None => {}
        }
        self.save_rules();
    }

    fn save_rules(&self) {
        if let Some(dir) = self.rules_path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let doc = RulesFile {
            version: 1,
            allow: self.allow.iter().cloned().collect(),
            deny: self.deny.iter().cloned().collect(),
        };
        if let Ok(text) = serde_json::to_string_pretty(&doc) {
            let _ = std::fs::write(&self.rules_path, text);
        }
    }

    /// 每个快照周期调用：检测、超时默认拒绝、证据采样与自动停止。
    pub fn tick(
        &mut self,
        now: u64,
        snap: &Snapshot,
        foreground_pid: Option<u32>,
    ) -> Vec<PrivacyAction> {
        let mut actions = Vec::new();

        // 1. 弹窗超时 = 默认拒绝。
        if let Some(p) = self.pending.clone() {
            if now >= self.prompt_created_at.saturating_add(self.decision_timeout) {
                self.pending = None;
                self.deny.insert(p.app_key.clone());
                self.allow.remove(&p.app_key);
                self.save_rules();
                actions.push(PrivacyAction::Log {
                    what: "privacy_timeout_deny".into(),
                    target: p.app_key.clone(),
                    detail: crate::tfmt!("{} · 超时默认拦截", "{} · blocked by default on timeout", p.reason),
                });
            }
        }

        // 3. 更新每个应用的外部长连接观察窗口。
        let mut seen = HashSet::new();
        for app in &snap.apps {
            if self.allow.contains(&app.key)
                || self.deny.contains(&app.key)
                || app.blocked
                || self.pending.is_some()
            {
                continue;
            }
            let Some((category, reason_text)) = classify_local_only(app) else {
                continue;
            };
            let Some(conn) = outbound_conn(app) else {
                continue;
            };
            if foreground_pid
                .map(|fg| app.pids.contains(&(fg as i32)))
                .unwrap_or(false)
            {
                continue;
            }
            seen.insert(app.key.clone());
            let first = match self.watch.entry(app.key.clone()) {
                std::collections::hash_map::Entry::Occupied(e) => e.get().first_seen,
                std::collections::hash_map::Entry::Vacant(e) => {
                    e.insert(Watch { first_seen: now });
                    now
                }
            };
            let dur = now.saturating_sub(first);
            if dur < self.min_duration {
                continue;
            }
            self.next_id = self.next_id.wrapping_add(1);
            let id = self.next_id;
            let prompt = ConsentPrompt {
                id,
                app_key: app.key.clone(),
                app_name: app.name.clone(),
                exe: app.exe.clone(),
                publisher: app.vendor.clone(),
                user: app.user.clone(),
                pids: app.pids.clone(),
                remote: conn.peer.clone(),
                bytes_up: app.total_up,
                bytes_down: app.total_down,
                duration_secs: dur,
                reason: crate::tfmt!("{}（{}）：后台外部长连接 {} 秒，{}", "{} ({}): background external connection for {} s, {}",
                    category, reason_text, dur, tr("当前无前台操作", "no foreground activity")
                ),
            };
            self.pending = Some(prompt.clone());
            self.prompt_created_at = now;
            actions.push(PrivacyAction::Block {
                key: app.key.clone(),
                pids: app.pids.clone(),
                why: crate::tfmt!("隐私保护拦截：{}", "Privacy guard blocked: {}", prompt.reason),
            });
            actions.push(PrivacyAction::Log {
                what: "privacy_prompt".into(),
                target: app.key.clone(),
                detail: crate::tfmt!("{} · 远端 {}", "{} · remote {}", prompt.reason, prompt.remote),
            });
            break;
        }
        self.watch.retain(|k, _| seen.contains(k));
        actions
    }

    pub fn decide(&mut self, id: u64, allow: bool, now: u64) -> Vec<PrivacyAction> {
        let mut actions = Vec::new();
        let Some(p) = self.pending.clone() else {
            return actions;
        };
        if p.id != id {
            return actions;
        }
        self.pending = None;
        if allow {
            self.allow.insert(p.app_key.clone());
            self.deny.remove(&p.app_key);
            self.save_rules();
            actions.push(PrivacyAction::Unblock {
                key: p.app_key.clone(),
            });
            actions.push(PrivacyAction::Log {
                what: "privacy_allow".into(),
                target: p.app_key.clone(),
                detail: crate::tfmt!("用户允许：{}", "User allowed: {}", p.reason),
            });
        } else {
            self.deny.insert(p.app_key.clone());
            self.allow.remove(&p.app_key);
            self.save_rules();
            actions.push(PrivacyAction::Block {
                key: p.app_key.clone(),
                pids: p.pids.clone(),
                why: crate::tfmt!("用户拒绝：{}", "User denied: {}", p.reason),
            });
            actions.push(PrivacyAction::Log {
                what: "privacy_deny".into(),
                target: p.app_key.clone(),
                detail: crate::tfmt!("用户拦截：{}", "User blocked: {}", p.reason),
            });
        }
        let _ = now;
        actions
    }

}

/// 明确属于“本地工具、通常不需要联网”的应用类别（初始模板，不是厂商黑名单）。
pub fn classify_local_only(app: &AppNet) -> Option<(&'static str, &'static str)> {
    let hay = format!("{} {}", app.name, app.exe).to_ascii_lowercase();
    const HINTS: &[(&str, &str, &str)] = &[
        ("wetype", "输入法", "输入法通常不需要在后台长期联网上传"),
        ("sogou", "输入法", "输入法通常不需要在后台长期联网上传"),
        ("qqpinyin", "输入法", "输入法通常不需要在后台长期联网上传"),
        (
            "baidupinyin",
            "输入法",
            "输入法通常不需要在后台长期联网上传",
        ),
        ("iflytek", "输入法", "输入法通常不需要在后台长期联网上传"),
        ("ime", "输入法", "输入法通常不需要在后台长期联网上传"),
        (
            "calculator",
            "计算器",
            "计算器属于本地工具，当前没有用户可见的联网功能",
        ),
        (
            "notepad",
            "记事本",
            "记事本属于本地工具，当前没有用户可见的联网功能",
        ),
        (
            "mspaint",
            "画图",
            "画图属于本地工具，当前没有用户可见的联网功能",
        ),
        (
            "snipping",
            "截图工具",
            "截图工具属于本地工具，当前没有用户可见的联网功能",
        ),
        ("cleaner", "清理工具", "本地清理工具不需要后台长连接上传"),
        ("optimizer", "优化工具", "本地优化工具不需要后台长连接上传"),
    ];
    for (needle, cat, reason) in HINTS {
        if hay.contains(needle) {
            // const 表里只能放中文原文；显示时再按语言翻。
            return Some((tr(cat, local_only_en(cat)), tr(reason, local_only_en(reason))));
        }
    }
    None
}

/// `classify_local_only` 的英文对照（键是 HINTS 表里的中文原文）。
fn local_only_en(zh: &'static str) -> &'static str {
    match zh {
        "输入法" => "IME",
        "输入法通常不需要在后台长期联网上传" => "IMEs usually do not need long-lived background uploads",
        "计算器" => "Calculator",
        "计算器属于本地工具，当前没有用户可见的联网功能" => "Calculator is a local tool with no user-visible networking",
        "记事本" => "Notepad",
        "记事本属于本地工具，当前没有用户可见的联网功能" => "Notepad is a local tool with no user-visible networking",
        "画图" => "Paint",
        "画图属于本地工具，当前没有用户可见的联网功能" => "Paint is a local tool with no user-visible networking",
        "截图工具" => "Snipping Tool",
        "截图工具属于本地工具，当前没有用户可见的联网功能" => "Snipping Tool is a local tool with no user-visible networking",
        "清理工具" => "Cleaner",
        "本地清理工具不需要后台长连接上传" => "Local cleaners do not need background uploads",
        "优化工具" => "Optimizer",
        "本地优化工具不需要后台长连接上传" => "Local optimizers do not need background uploads",
        other => other,
    }
}

fn is_loopback_peer(peer: &str) -> bool {
    peer.starts_with("127.")
        || peer.starts_with("[::1]")
        || peer.starts_with("0.0.0.0")
        || peer.starts_with("::1:")
        || peer == "::1"
}

pub fn outbound_conn(app: &AppNet) -> Option<&crate::model::Conn> {
    app.conn_list
        .iter()
        .find(|c| c.proto == "tcp" && !c.listen && c.state == "ESTAB" && !is_loopback_peer(&c.peer))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{AppNet, Conn};

    fn app(name: &str, exe: &str) -> AppNet {
        AppNet {
            key: format!("{exe}#0"),
            name: name.into(),
            exe: exe.into(),
            pids: vec![10],
            conns: 1,
            conn_list: vec![Conn {
                proto: "tcp".into(),
                peer: "203.0.113.10:443".into(),
                state: "ESTAB".into(),
                listen: false,
                ..Default::default()
            }],
            ..Default::default()
        }
    }

    #[test]
    fn classifies_local_only_templates_without_vendor_blacklist() {
        assert!(
            classify_local_only(&app("wetype_server.exe", r"C:\x\wetype_server.exe")).is_some()
        );
        assert!(classify_local_only(&app("notepad.exe", r"C:\x\notepad.exe")).is_some());
        assert!(classify_local_only(&app("chrome.exe", r"C:\x\chrome.exe")).is_none());
        assert!(classify_local_only(&app("Weixin.exe", r"C:\x\Weixin.exe")).is_none());
    }

    #[test]
    fn local_only_long_connection_prompts() {
        let dir = std::env::temp_dir().join(format!("skynet-privacy-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut g = PrivacyGuard::new(dir.clone());
        let mut a = app(
            "wetype_server.exe",
            r"C:\Program Files\Tencent\WeType\wetype_server.exe",
        );
        a.vendor = "Tencent".into();
        a.user = "U".into();
        a.total_up = 1234;
        let snap = Snapshot {
            apps: vec![a],
            ..Default::default()
        };
        assert!(g.tick(100, &snap, None).is_empty());
        let actions = g.tick(131, &snap, None);
        assert!(actions
            .iter()
            .any(|x| matches!(x, PrivacyAction::Block { .. })));
        let p = g.pending().cloned().expect("应生成上传授权提示");
        assert!(p.reason.contains("输入法"));
        let actions = g.decide(p.id, true, 134);
        assert!(actions
            .iter()
            .any(|x| matches!(x, PrivacyAction::Unblock { .. })));
        assert!(g.pending().is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ignores_loopback_and_detects_outbound() {
        let mut a = app("demo", r"C:\demo.exe");
        a.conn_list[0].peer = "127.0.0.1:8080".into();
        assert!(outbound_conn(&a).is_none());
        a.conn_list[0].peer = "203.0.113.10:443".into();
        assert!(outbound_conn(&a).is_some());
    }
}
