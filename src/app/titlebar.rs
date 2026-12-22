//! 标题栏与上传授权弹窗。

use super::*;

impl Sentinel {
    /// 自绘标题栏：标题 + 官网外链 + 窗口按钮，整条空白处可拖动。
    ///
    /// 关掉了系统装饰才有这一条——只有自绘才能把外链图标放进标题行。
    pub(super) fn title_bar(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        egui::Panel::top("titlebar")
            .exact_size(42.0)
            .frame(
                Frame::NONE
                    .fill(theme::CHROME)
                    .inner_margin(Margin::symmetric(10, 4))
                    .stroke(Stroke::new(1.0, theme::SEP)),
            )
            .show(ui, |ui| {
                let full = ui.available_rect_before_wrap();
                // 先注册拖动区（底层），再放控件（上层）——反过来的话按钮点不动。
                let drag =
                    ui.interact(full, ui.id().with("titlebar_drag"), Sense::click_and_drag());
                if drag.drag_started() {
                    ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
                }
                if drag.double_clicked() {
                    let max = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
                    ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(!max));
                }

                ui.horizontal_centered(|ui| {
                    // 应用图标：跟 Dock/托盘同一个图，只是这里画在标题行里
                    let tex = self
                        .icon_tex
                        .get_or_insert_with(|| load_app_icon(ui.ctx()))
                        .clone();
                    ui.add(egui::Image::new((tex.id(), egui::vec2(20.0, 20.0))));
                    ui.add_space(8.0);
                    ui.label(
                        RichText::new(tr("天网哨兵", "Skynet Firewall"))
                            .size(theme::font::SECTION)
                            .strong()
                            .color(theme::TEXT),
                    );
                    // 域名本身就是入口：平时跟副标题同灰度，悬停提亮、光标变手型。
                    // 颜色必须在绘制前定，而悬停结果绘制后才有——所以用上一帧的
                    // 悬停状态决定这一帧的颜色，差一帧肉眼看不出来。
                    let hot = self.link_hot;
                    let text = RichText::new("· Skynet.Club").size(theme::font::SMALL).color(if hot {
                        theme::TEXT
                    } else {
                        theme::FAINT
                    });
                    let resp = ui
                        .add(egui::Label::new(text).sense(Sense::click()))
                        .on_hover_text(tr("打开 skynet.club", "Open skynet.club"));
                    if resp.hovered() {
                        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                    }
                    if resp.hovered() != self.link_hot {
                        self.link_hot = resp.hovered();
                        ui.ctx().request_repaint();
                    }
                    if resp.clicked() {
                        crate::platform::open_url("https://skynet.club");
                    }

                    ui.add_space(16.0);
                    if navtab(ui, tr("网络", "Network"), self.view == ViewKind::Network, None) {
                        self.view = ViewKind::Network;
                    }
                    ui.add_space(6.0);
                    let badge = self.visible_consent().then_some("1");
                    if navtab(ui, tr("上传授权", "Upload consent"), self.view == ViewKind::Privacy, badge) {
                        self.view = ViewKind::Privacy;
                    }

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if win_button(ui, WinBtn::Close) {
                            // 交给 close_action 决定：有托盘就收起（服务连接不动），
                            // 没托盘才真的退出并断开会话。
                            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                        }
                        if win_button(ui, WinBtn::Max) {
                            let max = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
                            ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(!max));
                        }
                        if win_button(ui, WinBtn::Min) {
                            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
                        }
                        // 最小化的左边：哨兵模式按钮（方块+圆点图标 + 文字，对齐 Demo 的 .sentinel-btn）
                        if sentinel_button(ui) {
                            self.enter_mini(&ctx);
                        }
                    });
                });
            });
    }

    pub(super) fn visible_consent(&self) -> bool {
        self.snap.consent.is_some() && (self.rule_actions_available() || self.feed == Feed::Demo)
    }

    pub(super) fn consent_modal(&mut self, ctx: &egui::Context) {
        if !self.visible_consent() {
            self.last_prompt_id = None;
            return;
        }
        let Some(p) = self.snap.consent.clone() else {
            self.last_prompt_id = None;
            return;
        };
        if self.last_prompt_id != Some(p.id) {
            self.last_prompt_id = Some(p.id);
        }
        let tex = self
            .icon_tex
            .get_or_insert_with(|| load_app_icon(ctx))
            .clone();
        let mut cmd: Option<Cmd> = None;
        let screen = ctx.content_rect();
        let width = 540.0;
        let modal_pos = pos2(
            (screen.center().x - width / 2.0).max(8.0),
            (screen.center().y - 175.0).max(8.0),
        );
        // 遮罩暗层（Demo 的 .overlay：rgba(7,9,7,.62)）
        egui::Area::new(egui::Id::new("consent_overlay"))
            .order(egui::Order::Middle)
            .fixed_pos(screen.min)
            .show(ctx, |ui| {
                ui.painter().rect_filled(
                    screen,
                    0.0,
                    theme::SCRIM,
                );
            });
        egui::Area::new(egui::Id::new("consent_modal"))
            .order(egui::Order::Foreground)
            .fixed_pos(modal_pos)
            .show(ctx, |ui| {
                Frame::NONE
                    .fill(theme::MODAL_BG)
                    .stroke(Stroke::new(1.0, theme::WARN.gamma_multiply(0.75)))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(Margin::same(20))
                    .show(ui, |ui| {
                        ui.set_width(width - 40.0);
                        ui.horizontal(|ui| {
                            ui.add(egui::Image::new((tex.id(), vec2(22.0, 22.0))));
                            ui.add_space(6.0);
                            ui.label(
                                RichText::new(tr("是否允许该应用上传数据？", "Allow this app to upload data?"))
                                    .size(theme::font::TITLE)
                                    .strong()
                                    .color(theme::TEXT),
                            );
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                Frame::NONE
                                    .fill(theme::DANGER.gamma_multiply(0.14))
                                    .stroke(Stroke::new(
                                        1.0,
                                        theme::DANGER.gamma_multiply(0.45),
                                    ))
                                    .corner_radius(CornerRadius::same(10))
                                    .inner_margin(Margin::symmetric(8, 3))
                                    .show(ui, |ui| {
                                        ui.label(
                                            RichText::new(tr("● 已阻断", "● Blocked"))
                                                .size(theme::font::LABEL)
                                                .color(theme::DANGER),
                                        );
                                    });
                            });
                        });
                        ui.add_space(14.0);
                        let app_name = if p.app_name.is_empty() {
                            tr("未知应用", "Unknown app")
                        } else {
                            p.app_name.as_str()
                        };
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            ui.label(
                                RichText::new(app_name)
                                    .size(theme::font::SECTION)
                                    .strong()
                                    .color(theme::TEXT),
                            );
                            if !p.publisher.is_empty() {
                                Frame::NONE
                                    .fill(theme::DOCK)
                                    .stroke(Stroke::new(1.0, theme::SEP))
                                    .corner_radius(CornerRadius::same(3))
                                    .inner_margin(Margin::symmetric(6, 2))
                                    .show(ui, |ui| {
                                        ui.label(
                                            RichText::new(crate::tfmt!("发布者 {}", "Publisher {}", p.publisher))
                                                .size(theme::font::LABEL)
                                                .color(theme::DIM),
                                        );
                                    });
                            }
                        });
                        ui.add_space(4.0);
                        let mut detail = String::new();
                        if !p.exe.is_empty() {
                            detail.push_str(&p.exe);
                        }
                        if let Some(pid) = p.pids.first() {
                            if !detail.is_empty() {
                                detail.push_str(" · ");
                            }
                            detail.push_str(&format!("PID {pid}"));
                        }
                        if !p.user.is_empty() {
                            if !detail.is_empty() {
                                detail.push_str(" · ");
                            }
                            detail.push_str(&p.user);
                        }
                        if !detail.is_empty() {
                            ui.add(
                                egui::Label::new(
                                    RichText::new(detail)
                                        .size(theme::font::LABEL)
                                        .monospace()
                                        .color(theme::FAINT),
                                )
                                .truncate(),
                            );
                        }
                        ui.add_space(2.0);
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(tr("远端", "Remote")).size(theme::font::SMALL).color(theme::FAINT));
                            ui.add(
                                egui::Label::new(
                                    RichText::new(&p.remote)
                                        .size(theme::font::SMALL)
                                        .monospace()
                                        .color(theme::TEXT),
                                )
                                .wrap(),
                            );
                        });
                        ui.add_space(10.0);
                        let (sep_rect, _) = ui.allocate_exact_size(
                            vec2(ui.available_width(), 1.0),
                            Sense::hover(),
                        );
                        ui.painter().rect_filled(sep_rect, 0.0, theme::SEP);
                        ui.add_space(10.0);
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
                            for (label, value) in [
                                (tr("后台上传", "Background upload"), human_bytes(p.bytes_up)),
                                (tr("下行", "Down"), human_bytes(p.bytes_down)),
                                (tr("长连接", "Long conn"), crate::tfmt!("{} 秒", "{} s", p.duration_secs)),
                            ] {
                                Frame::NONE
                                    .fill(theme::ROW_ALT)
                                    .stroke(Stroke::new(1.0, theme::SEP))
                                    .corner_radius(CornerRadius::same(4))
                                    .inner_margin(Margin::symmetric(8, 4))
                                    .show(ui, |ui| {
                                        ui.label(
                                            RichText::new(format!("{label} {value}"))
                                                .size(theme::font::SMALL)
                                                .color(theme::TEXT),
                                        );
                                    });
                            }
                        });
                        ui.add_space(10.0);
                        Frame::NONE
                            .fill(theme::WARN.gamma_multiply(0.12))
                            .stroke(Stroke::new(1.0, theme::WARN.gamma_multiply(0.45)))
                            .corner_radius(CornerRadius::same(5))
                            .inner_margin(Margin::symmetric(10, 8))
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.horizontal_wrapped(|ui| {
                                    Frame::NONE
                                        .fill(theme::WARN)
                                        .corner_radius(CornerRadius::same(3))
                                        .inner_margin(Margin::symmetric(5, 1))
                                        .show(ui, |ui| {
                                            ui.label(
                                                RichText::new(tr("判定", "Verdict"))
                                                    .size(theme::font::TINY)
                                                    .strong()
                                                    .color(theme::BG),
                                            );
                                        });
                                    ui.add_space(4.0);
                                    let reason = if p.reason.is_empty() {
                                        tr("该应用正在后台上传数据", "This app is uploading data in the background")
                                    } else {
                                        p.reason.as_str()
                                    };
                                    ui.label(
                                        RichText::new(reason).size(theme::font::BODY).strong().color(
                                            theme::WARN_TEXT,
                                        ),
                                    );
                                });
                            });
                        ui.add_space(6.0);
                        ui.label(
                            RichText::new(tr("仅基于行为元数据，未检查加密内容", "Based on behavioral metadata only; encrypted content is not inspected"))
                                .size(theme::font::LABEL)
                                .color(theme::FAINT),
                        );
                        ui.add_space(14.0);
                        let total_w = ui.available_width();
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 10.0;
                            let deny_w = (total_w * 0.57).max(180.0);
                            let allow_w = (total_w - deny_w - 10.0).max(120.0);
                            if ui
                                .add_enabled(
                                    self.rule_actions_available(),
                                    Button::new(
                                        RichText::new(tr("否 / 拦截（默认）", "No / Block (default)"))
                                            .size(theme::font::BODY)
                                            .strong()
                                            .color(theme::DANGER_TEXT),
                                    )
                                    .fill(theme::DANGER_BG)
                                    .min_size(vec2(deny_w, 34.0)),
                                )
                                .clicked()
                            {
                                cmd = Some(Cmd::ConsentDecision {
                                    id: p.id,
                                    allow: false,
                                });
                            }
                            if ui
                                .add_enabled(
                                    self.rule_actions_available(),
                                    Button::new(
                                        RichText::new(tr("是 / 允许", "Yes / Allow")).size(theme::font::BODY).color(theme::TEXT),
                                    )
                                    .fill(theme::FIELD)
                                    .min_size(vec2(allow_w, 34.0)),
                                )
                                .clicked()
                            {
                                cmd = Some(Cmd::ConsentDecision {
                                    id: p.id,
                                    allow: true,
                                });
                            }
                        });
                    });
            });
        if let Some(c) = cmd {
            self.send(ctx, c);
        }
    }
}
