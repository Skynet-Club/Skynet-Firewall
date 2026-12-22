//! 规则与进程操作：阻断开关状态、命令发送、关闭进程。

use super::*;

impl Sentinel {
    pub(super) fn rule_actions_available(&self) -> bool {
        self.feed == Feed::Live && self.helper.is_some() && !self.quitting
    }

    pub(super) fn rule_switch_state(&self, app: &AppNet) -> (bool, bool) {
        match self.pending_rules.get(&app.key) {
            Some(&target) => (target, true),
            None => (app.rule_state.as_ref().map_or(app.blocked, |state| state.desired), false),
        }
    }

    pub(super) fn require_rule_actions(&mut self) -> bool {
        if self.rule_actions_available() {
            return true;
        }
        let reason = match self.feed {
            Feed::Demo => tr("演示数据不能修改规则", "Rules cannot be changed in demo mode"),
            Feed::Connecting => tr("等待服务快照，暂不能操作", "Waiting for the first snapshot"),
            Feed::Disconnected => tr("服务未连接，无法操作", "Service offline; action unavailable"),
            Feed::ReadOnly => tr("服务只读，无法操作", "Read-only service; action unavailable"),
            Feed::Live => tr("暂不能操作", "Action unavailable"),
        };
        self.notice = Some((reason.into(), theme::WARN));
        false
    }

    pub(super) fn send(&mut self, ctx: &egui::Context, cmd: Cmd) {
        let rule = match &cmd {
            Cmd::Block { key } => Some((key, true)),
            Cmd::Unblock { key } => Some((key, false)),
            _ => None,
        };
        if self.feed == Feed::Demo {
            if let Some((key, target)) = rule {
                if let Some(app) = self.snap.apps.iter_mut().find(|a| &a.key == key) {
                    app.blocked = target;
                    self.snap.rule_count = self.snap.apps.iter().filter(|a| a.blocked).count();
                    self.notice = Some((tr("仅演示：未修改系统规则", "Demo only: system rules unchanged").into(), theme::DIM));
                    ctx.request_discard("demo rule switch");
                    ctx.request_repaint();
                }
                return;
            }
        }
        if !self.require_rule_actions() { return; }
        // 只操作最新快照中的应用；确认期间不重复下发或反向覆盖。
        if rule.is_some_and(|(key, _)| {
            self.pending_rules.contains_key(key) || !self.snap.apps.iter().any(|app| &app.key == key)
        }) {
            return;
        }
        let Some(h) = self.helper.as_mut() else { return };
        match h.send(&cmd) {
            Ok(()) => {
                if let Some((key, target)) = rule {
                    self.pending_rules.insert(key.clone(), target);
                    self.notice = None;
                    // 详情开关在动作处理前已经画过；用同一帧的后续 pass 绘出确认态。
                    ctx.request_discard("rule switch pending");
                    if !ctx.will_discard() {
                        ctx.request_repaint();
                    }
                }
            }
            Err(e) => {
                self.disconnect();
                self.link_error = Some(e);
                ctx.request_repaint();
            }
        }
    }

    pub(super) fn toggle_block(&mut self, ctx: &egui::Context, app: &AppNet) {
        // 命令以服务快照为准；pending 只影响开关显示。
        self.send(ctx, rule_actions(app).0.command(app.key.clone()));
    }

    /// 「关闭进程」的两步确认。详情卡和右键菜单共用，行为不会走偏。
    pub(super) fn request_kill(&mut self, ctx: &egui::Context, app: &AppNet) {
        if !self.require_rule_actions() {
            return;
        }
        match kill_step(
            self.kill_confirm.as_ref(),
            &app.key,
            std::time::Instant::now(),
        ) {
            KillStep::Fire => {
                self.send(ctx, Cmd::Kill {
                    key: app.key.clone(),
                    exe: app.exe.clone(),
                });
                self.kill_confirm = None;
            }
            KillStep::Arm(until) => {
                self.kill_confirm = Some((app.key.clone(), until));
                self.notice = Some((tr("再点一次确认关闭进程", "Click again to confirm closing the process").into(), theme::WARN));
            }
        }
    }
}
