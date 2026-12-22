use super::term::kv;
use super::widgets::{action_button, ActionIcon};
use crate::i18n::tr;
use crate::model::{AppNet, Cmd};
use crate::theme;
use egui::{pos2, vec2, Color32, CornerRadius, RichText, Sense, Ui, WidgetInfo, WidgetType};

/// 文字在左、轨道在右的开关，整块（含文字）可点。不播动画：确认态/回滚必须当帧到位。
pub(super) fn labeled_switch(
    ui: &mut Ui,
    label: &str,
    on: bool,
    label_color: Color32,
    hint: &str,
) -> bool {
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_owned(), egui::FontId::proportional(11.0), label_color);
    let (hit, response) = ui.allocate_exact_size(vec2(galley.size().x + 38.0, 24.0), Sense::click());
    let rect = egui::Rect::from_center_size(pos2(hit.right() - 13.0, hit.center().y), vec2(26.0, 14.0));
    ui.painter().galley(pos2(hit.left() + 3.0, hit.center().y - galley.size().y / 2.0), galley, label_color);
    let (track, knob_x) = if on {
        (Color32::from_rgb(0x6d, 0xa3, 0x7a), rect.right() - 7.0)
    } else {
        (Color32::from_rgb(0x4c, 0x53, 0x4c), rect.left() + 7.0)
    };
    let painter = ui.painter();
    painter.rect_filled(rect, CornerRadius::same(7), track);
    painter.circle_filled(pos2(knob_x, rect.center().y), 5.0, Color32::from_rgb(0xee, 0xf2, 0xee));
    response.widget_info(|| WidgetInfo::selected(
        WidgetType::Checkbox,
        response.enabled(),
        on,
        label,
    ));
    response.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(hint).clicked()
}

pub(super) fn intent_switch(ui: &mut Ui, on: bool) -> bool {
    labeled_switch(
        ui,
        tr("网络拦截", "Network blocking"),
        on,
        theme::DIM,
        tr("按应用拦截出站及入站连接，不只限制上传。", "Blocks both outgoing and incoming connections for this app, not uploads alone."),
    )
}

/// 「关闭进程」开关：上膛（确认态）亮红并改文案，3 秒内再点才真正结束进程。
pub(super) fn kill_switch(ui: &mut Ui, armed: bool) -> bool {
    let (label, color) = if armed {
        (tr("确认关闭", "Confirm close"), theme::DANGER)
    } else {
        (tr("关闭进程", "End process"), theme::DIM)
    };
    labeled_switch(
        ui, label, armed, color,
        tr("强制结束该应用的进程（不可撤销）", "Force this app to quit; cannot be undone"),
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum RuleAction {
    Block,
    Unblock,
    RetryBlock,
    RetryUnblock,
}

pub(super) fn rule_actions(app: &AppNet) -> (RuleAction, Option<RuleAction>) {
    use RuleAction::*;
    match &app.rule_state {
        Some(state) if state.desired && !state.effective => (RetryBlock, Some(Unblock)),
        Some(state) if state.desired => (Unblock, None),
        // 四条过滤器只删掉一部分时 effective 也可能为 false，仍须能清理剩余项。
        Some(state) if state.effective || state.error.is_some() => (RetryUnblock, None),
        None if app.blocked => (Unblock, None),
        _ => (Block, None),
    }
}

impl RuleAction {
    pub(super) fn command(self, key: String) -> Cmd {
        match self {
            Self::Block | Self::RetryBlock => Cmd::Block { key },
            Self::Unblock | Self::RetryUnblock => Cmd::Unblock { key },
        }
    }

    pub(super) fn button(self, ui: &mut Ui) -> bool {
        let (label, hint, icon, color) = match self {
            Self::Block => (
                tr("拦截", "Block"),
                tr("保存拦截意图并应用 WFP 规则", "Save block intent and apply WFP rules"),
                ActionIcon::Ban,
                theme::DANGER,
            ),
            Self::Unblock => (
                tr("解除拦截", "Unblock"),
                tr("撤销拦截意图并移除 WFP 规则", "Clear block intent and remove WFP rules"),
                ActionIcon::Check,
                theme::DIM,
            ),
            Self::RetryBlock => (
                tr("重试拦截", "Retry block"),
                tr("重试应用已保存的拦截规则", "Retry applying the saved block rule"),
                ActionIcon::Ban,
                theme::WARN,
            ),
            Self::RetryUnblock => (
                tr("重试解除", "Retry unblock"),
                tr("重试清除残留的 WFP 规则", "Retry removing remaining WFP filters"),
                ActionIcon::Check,
                theme::WARN,
            ),
        };
        action_button(ui, icon, label, color, hint)
    }
}

pub(super) fn rule_status(ui: &mut Ui, app: &AppNet, demo: bool, stale: bool) {
    if stale {
        ui.label(
            RichText::new(tr("上次快照", "Last snapshot"))
                .size(10.5)
                .color(theme::WARN),
        );
    }
    if let Some(state) = &app.rule_state {
        let intent = if state.desired { tr("已保存", "Saved") } else { tr("未保存", "Not saved") };
        let actual = if state.effective {
            tr("已生效", "Active")
        } else if state.error.is_some() {
            tr("未确认完全生效", "Full block unconfirmed")
        } else {
            tr("未生效", "Inactive")
        };
        kv(ui, tr("规则保存状态", "Saved rule"), intent);
        kv(ui, tr("WFP 实际", "WFP status"), actual);
        if let Some(error) = &state.error {
            ui.add(egui::Label::new(
                RichText::new(format!("{}: {error}", tr("规则错误", "Rule error")))
                    .size(10.5)
                    .color(theme::DANGER),
            ).wrap());
        }
    } else if demo {
        let status = if app.blocked { tr("模拟拦截", "Simulated block") } else { tr("未拦截", "Not blocked") };
        kv(ui, tr("状态", "Status"), status);
    } else {
        let report = if app.blocked {
            tr("旧版上报拦截", "Legacy report: blocked")
        } else {
            tr("旧版未上报拦截", "Legacy report: not blocked")
        };
        kv(ui, tr("服务上报", "Service report"), report);
        kv(ui, tr("WFP 实际", "WFP status"), tr("未验证", "Unverified"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::RuleState;

    #[test]
    fn failed_release_remains_retryable_with_no_saved_rule() {
        for effective in [true, false] {
            let app = AppNet {
                blocked: effective,
                rule_state: Some(RuleState {
                    desired: false,
                    effective,
                    error: Some("could not remove filter".into()),
                }),
                ..Default::default()
            };
            assert_eq!(rule_actions(&app), (RuleAction::RetryUnblock, None));
            assert!(matches!(rule_actions(&app).0.command("fake".into()), Cmd::Unblock { key } if key == "fake"));
        }
    }

    #[test]
    fn saved_but_ineffective_rule_can_be_retried_or_removed() {
        let app = AppNet {
            rule_state: Some(RuleState { desired: true, effective: false, error: None }),
            ..Default::default()
        };
        assert_eq!(rule_actions(&app), (RuleAction::RetryBlock, Some(RuleAction::Unblock)));
    }
}
