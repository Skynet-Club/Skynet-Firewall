//! 隐私上传授权（0.5.0 基础版）。
//!
//! 默认保护：本地工具/输入法等不应联网的应用出现后台外部长连接时，
//! 先阻断，再让用户选择“否/拦截”或“是/允许”；勾选“事件追溯”时只对当前事件
//! 做定向取证。本模块只负责状态机、规则和证据文件，WFP 操作由 service 执行。

use crate::model::{AppNet, ConsentPrompt, Snapshot};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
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
    #[serde(default)]
    evidence_dir: Option<String>,
}

struct Watch {
    first_seen: u64,
}

struct EvidenceSession {
    prompt_id: u64,
    app_key: String,
    app_name: String,
    until: u64,
    dir: PathBuf,
    seq: u64,
    prev_hash: String,
}

pub struct PrivacyGuard {
    rules_path: PathBuf,
    data_dir: PathBuf,
    allow: HashSet<String>,
    deny: HashSet<String>,
    custom_evidence_dir: Option<String>,
    pending: Option<ConsentPrompt>,
    prompt_created_at: u64,
    next_id: u64,
    watch: HashMap<String, Watch>,
    evidence: Option<EvidenceSession>,
    min_duration: u64,
    decision_timeout: u64,
    evidence_secs: u64,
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
            data_dir,
            allow: file.allow.into_iter().collect(),
            deny: file.deny.into_iter().collect(),
            custom_evidence_dir: file.evidence_dir.filter(|s| !s.trim().is_empty()),
            pending: None,
            prompt_created_at: 0,
            next_id: (crate::model::now_unix() % 1_000_000) + 1,
            watch: HashMap::new(),
            evidence: None,
            min_duration: if fast { 5 } else { 30 },
            decision_timeout: if fast { 12 } else { 30 },
            evidence_secs: if fast { 90 } else { 15 * 60 },
        }
    }

    pub fn pending(&self) -> Option<&ConsentPrompt> {
        self.pending.as_ref()
    }

    pub fn evidence_active(&self) -> bool {
        self.evidence.is_some()
    }

    pub fn evidence_label(&self) -> String {
        self.evidence
            .as_ref()
            .map(|e| format!("正在取证：{}", e.app_name))
            .unwrap_or_default()
    }

    pub fn evidence_root(&self) -> PathBuf {
        self.custom_evidence_dir
            .as_ref()
            .map(PathBuf::from)
            .unwrap_or_else(|| self.data_dir.join("evidence"))
    }

    pub fn evidence_dir_display(&self) -> String {
        self.evidence_root().display().to_string()
    }

    pub fn evidence_target(&self) -> String {
        self.evidence
            .as_ref()
            .map(|e| e.app_key.clone())
            .unwrap_or_default()
    }

    pub fn evidence_session_dir(&self) -> String {
        self.evidence
            .as_ref()
            .map(|e| e.dir.display().to_string())
            .unwrap_or_default()
    }

    pub fn set_evidence_dir(
        &mut self,
        path: String,
        now: u64,
        snap: &Snapshot,
    ) -> Vec<PrivacyAction> {
        let mut actions = Vec::new();
        let trimmed = path.trim().trim_matches('"').to_string();
        self.custom_evidence_dir = if trimmed.is_empty() {
            None
        } else {
            Some(trimmed)
        };
        self.save_rules();
        let dir_display = self.evidence_dir_display();
        if let Some(p) = self.pending.as_mut() {
            p.evidence_dir = dir_display;
        }
        let tracing = self.pending.as_ref().map(|p| p.tracing).unwrap_or(false);
        if self.evidence.is_some() {
            self.stop_evidence(now, "dir_changed", &mut actions);
            if tracing {
                if let Some(p) = self.pending.clone() {
                    let _ = self.start_evidence(&p, now, snap, &mut actions);
                }
            }
        }
        actions.push(PrivacyAction::Log {
            what: "evidence_dir".into(),
            target: self.evidence_dir_display(),
            detail: "取证保存目录已变更".into(),
        });
        actions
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
            evidence_dir: self.custom_evidence_dir.clone(),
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

        // 1. 正在取证的会话：按秒采样目标应用；到期自动结束。
        if let Some(ev) = self.evidence.as_ref() {
            if now >= ev.until {
                self.stop_evidence(now, "timeout", &mut actions);
            } else {
                let target = snap.apps.iter().find(|a| a.key == ev.app_key).cloned();
                self.evidence_sample(now, target.as_ref(), &mut actions);
            }
        }

        // 2. 弹窗超时 = 默认拒绝。
        if let Some(p) = self.pending.clone() {
            if now >= self.prompt_created_at.saturating_add(self.decision_timeout) {
                self.pending = None;
                self.deny.insert(p.app_key.clone());
                self.allow.remove(&p.app_key);
                self.save_rules();
                actions.push(PrivacyAction::Log {
                    what: "privacy_timeout_deny".into(),
                    target: p.app_key.clone(),
                    detail: format!("{} · 超时默认拦截", p.reason),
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
                reason: format!(
                    "{}（{}）：后台外部长连接 {} 秒，{}",
                    category, reason_text, dur, "当前无前台操作"
                ),
                tracing: false,
                evidence_dir: self.evidence_dir_display(),
            };
            self.pending = Some(prompt.clone());
            self.prompt_created_at = now;
            actions.push(PrivacyAction::Block {
                key: app.key.clone(),
                pids: app.pids.clone(),
                why: format!("隐私保护拦截：{}", prompt.reason),
            });
            actions.push(PrivacyAction::Log {
                what: "privacy_prompt".into(),
                target: app.key.clone(),
                detail: format!("{} · 远端 {}", prompt.reason, prompt.remote),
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
                detail: format!("用户允许：{}", p.reason),
            });
        } else {
            self.deny.insert(p.app_key.clone());
            self.allow.remove(&p.app_key);
            self.save_rules();
            actions.push(PrivacyAction::Block {
                key: p.app_key.clone(),
                pids: p.pids.clone(),
                why: format!("用户拒绝：{}", p.reason),
            });
            actions.push(PrivacyAction::Log {
                what: "privacy_deny".into(),
                target: p.app_key.clone(),
                detail: format!("用户拦截：{}", p.reason),
            });
        }
        let _ = now;
        actions
    }

    pub fn evidence_toggle(
        &mut self,
        prompt_id: u64,
        on: bool,
        now: u64,
        snap: &Snapshot,
    ) -> Vec<PrivacyAction> {
        let mut actions = Vec::new();
        if on {
            let Some(p) = self.pending.clone() else {
                return actions;
            };
            if p.id != prompt_id {
                return actions;
            }
            if self.evidence.is_none() {
                let _ = self.start_evidence(&p, now, snap, &mut actions);
            }
            if let Some(p) = self.pending.as_mut() {
                p.tracing = true;
            }
        } else {
            if self
                .pending
                .as_ref()
                .map(|p| p.id == prompt_id)
                .unwrap_or(false)
            {
                if let Some(p) = self.pending.as_mut() {
                    p.tracing = false;
                }
            }
            if self
                .evidence
                .as_ref()
                .map(|e| e.prompt_id == prompt_id)
                .unwrap_or(false)
            {
                self.stop_evidence(now, "user_stop", &mut actions);
            }
        }
        actions
    }

    pub fn stop_evidence(&mut self, now: u64, reason: &str, actions: &mut Vec<PrivacyAction>) {
        let Some(ev) = self.evidence.take() else {
            return;
        };
        self.write_manifest(&ev);
        if let Some(p) = self.pending.as_mut() {
            if p.id == ev.prompt_id {
                p.tracing = false;
            }
        }
        actions.push(PrivacyAction::Log {
            what: "evidence_stop".into(),
            target: ev.app_key.clone(),
            detail: format!("取证结束（{reason}），共 {} 条采样", ev.seq),
        });
        let _ = now;
    }

    fn start_evidence(
        &mut self,
        p: &ConsentPrompt,
        now: u64,
        snap: &Snapshot,
        actions: &mut Vec<PrivacyAction>,
    ) -> Result<(), String> {
        let _ = snap;
        let mut root = self.evidence_root();
        let mut dir = root.join(format!("incident-{}", p.id));
        if std::fs::create_dir_all(&dir).is_err() {
            // 用户指定目录不可写时退回默认 ProgramData，避免静默丢证据。
            root = self.data_dir.join("evidence");
            dir = root.join(format!("incident-{}", p.id));
            std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        }
        let meta = serde_json::json!({
            "version": 1,
            "incident_id": p.id,
            "started_at": now,
            "until": now + self.evidence_secs,
            "app_key": p.app_key,
            "app_name": p.app_name,
            "exe": p.exe,
            "publisher": p.publisher,
            "user": p.user,
            "pids": p.pids,
            "remote": p.remote,
            "reason": p.reason,
            "scope": "仅当前事件关联应用组的连接/上传元数据；不含内容、音视频或 TLS 明文",
        });
        let _ = std::fs::write(
            dir.join("meta.json"),
            serde_json::to_string_pretty(&meta).unwrap_or_default(),
        );
        let mut ev = EvidenceSession {
            prompt_id: p.id,
            app_key: p.app_key.clone(),
            app_name: p.app_name.clone(),
            until: now + self.evidence_secs,
            dir,
            seq: 0,
            prev_hash: "genesis".into(),
        };
        ev.seq += 1;
        let _ = Self::write_evidence_line(
            &mut ev,
            now,
            "session_start",
            serde_json::json!({ "app": p.app_name, "exe": p.exe, "remote": p.remote }),
        );
        self.evidence = Some(ev);
        actions.push(PrivacyAction::Log {
            what: "evidence_start".into(),
            target: p.app_key.clone(),
            detail: format!("开始定向取证：{}", p.app_name),
        });
        Ok(())
    }

    fn write_evidence_line(
        ev: &mut EvidenceSession,
        now: u64,
        event: &str,
        payload: serde_json::Value,
    ) -> Result<(), String> {
        let base = serde_json::json!({
            "seq": ev.seq,
            "ts": now,
            "event": event,
            "prev_hash": ev.prev_hash,
            "payload": payload,
        });
        let base_text = serde_json::to_string(&base).map_err(|e| e.to_string())?;
        let mut h = Sha256::new();
        h.update(ev.prev_hash.as_bytes());
        h.update(base_text.as_bytes());
        let hash = format!("{:x}", h.finalize());
        let mut line = base;
        line["hash"] = serde_json::Value::String(hash.clone());
        ev.prev_hash = hash;
        let path = ev.dir.join("timeline.jsonl");
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .map_err(|e| e.to_string())?;
        use std::io::Write;
        writeln!(f, "{}", serde_json::to_string(&line).unwrap_or_default())
            .map_err(|e| e.to_string())
    }

    fn evidence_sample(
        &mut self,
        now: u64,
        target: Option<&AppNet>,
        actions: &mut Vec<PrivacyAction>,
    ) {
        let Some(ev) = self.evidence.as_mut() else {
            return;
        };
        let payload = match target {
            Some(a) => serde_json::json!({
                "app": a.name,
                "pids": a.pids,
                "blocked": a.blocked,
                "up_bps": a.up_bps,
                "down_bps": a.down_bps,
                "total_up": a.total_up,
                "total_down": a.total_down,
                "conns": a.conn_list.iter().map(|c| serde_json::json!({
                    "proto": c.proto,
                    "peer": c.peer,
                    "state": c.state,
                    "sent": c.sent,
                    "recv": c.recv,
                })).collect::<Vec<_>>(),
            }),
            None => serde_json::json!({ "missing": true }),
        };
        ev.seq += 1;
        let _ = Self::write_evidence_line(ev, now, "sample", payload);
        let _ = actions;
    }

    fn write_manifest(&self, ev: &EvidenceSession) {
        let mut out = String::new();
        for name in ["meta.json", "timeline.jsonl"] {
            if let Ok(bytes) = std::fs::read(ev.dir.join(name)) {
                let mut h = Sha256::new();
                h.update(&bytes);
                out.push_str(&format!("{:x}  {name}\n", h.finalize()));
            }
        }
        out.push_str(&format!(
            "final_seq {}\nfinal_hash {}\n",
            ev.seq, ev.prev_hash
        ));
        let _ = std::fs::write(ev.dir.join("manifest.sha256"), out);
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
            return Some((cat, reason));
        }
    }
    None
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
    fn local_only_long_connection_prompts_and_records_evidence() {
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
        let _ = g.evidence_toggle(p.id, true, 132, &snap);
        assert!(g.evidence_active());
        let _ = g.evidence_toggle(p.id, false, 133, &snap);
        assert!(!g.evidence_active());
        let actions = g.decide(p.id, true, 134);
        assert!(actions
            .iter()
            .any(|x| matches!(x, PrivacyAction::Unblock { .. })));
        assert!(g.pending().is_none());
        let ev_dir = dir.join("evidence").join(format!("incident-{}", p.id));
        assert!(ev_dir.join("meta.json").exists());
        assert!(ev_dir.join("timeline.jsonl").exists());
        assert!(ev_dir.join("manifest.sha256").exists());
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
