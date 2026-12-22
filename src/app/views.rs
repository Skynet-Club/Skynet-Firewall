//! 上传授权 / 传感器页、顶部工具条、底部状态栏、全机流量总览。

use super::*;

impl Sentinel {
    pub(super) fn privacy_view(&mut self, ui: &mut Ui) {
        let rules = self.snap.privacy_rules.clone();
        let pending = self.visible_consent();
        let writable = self.rule_actions_available();
        let mut cmd: Option<Cmd> = None;
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                Frame::NONE
                    .fill(theme::BG)
                    .inner_margin(Margin::symmetric(16, 12))
                    .show(ui, |ui| {
                        ui.label(RichText::new(tr("上传授权", "Upload consent")).size(theme::font::DISPLAY).strong().color(theme::TEXT));
                        ui.label(
                            RichText::new(tr("默认保护：可疑后台上传先拦截，再由你决定是否允许", "Default protection: suspicious background uploads are blocked first, then you decide"))
                                .size(theme::font::SMALL)
                                .color(theme::FAINT),
                        );
                        ui.add_space(12.0);
                        Frame::NONE
                            .fill(theme::ROW_ALT)
                            .stroke(Stroke::new(1.0, theme::SEP))
                            .corner_radius(CornerRadius::same(6))
                            .inner_margin(Margin::same(12))
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.horizontal(|ui| {
                                    ui.label(
                                        RichText::new(if pending { tr("待处理请求 · 1", "Pending request · 1") } else { tr("待处理请求 · 0", "Pending requests · 0") })
                                            .size(theme::font::BODY)
                                            .strong()
                                            .color(theme::TEXT),
                                    );
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        ui.label(
                                            RichText::new(if pending { tr("有上传请求等待决定", "Upload requests waiting for a decision") } else { tr("当前没有待处理请求", "No pending requests") })
                                                .size(theme::font::SMALL)
                                                .color(if pending { theme::WARN } else { theme::FAINT }),
                                        );
                                    });
                                });
                            });
                        ui.add_space(12.0);
                        Frame::NONE
                            .fill(theme::ROW_ALT)
                            .stroke(Stroke::new(1.0, theme::SEP))
                            .corner_radius(CornerRadius::same(6))
                            .inner_margin(Margin::same(12))
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.label(
                                    RichText::new(crate::tfmt!("授权规则 · {}", "Consent rules · {}", rules.len()))
                                        .size(theme::font::BODY)
                                        .strong()
                                        .color(theme::TEXT),
                                );
                                ui.label(
                                    RichText::new(tr("所有“允许 / 拦截”决定都从这里管理；撤销后下一次上传会重新询问。", "All allow/block decisions are managed here; after revoking, the next upload asks again."))
                                        .size(theme::font::LABEL)
                                        .color(theme::FAINT),
                                );
                                ui.add_space(6.0);
                                if rules.is_empty() {
                                    ui.label(RichText::new(tr("还没有授权规则。", "No consent rules yet.")).size(theme::font::SMALL).color(theme::FAINT));
                                }
                                for r in &rules {
                                    ui.separator();
                                    ui.horizontal(|ui| {
                                        ui.label(RichText::new(&r.app).size(theme::font::BODY).color(theme::TEXT));
                                        ui.label(
                                            RichText::new(if r.allow { tr("允许", "Allow") } else { tr("拦截", "Block") })
                                                .size(theme::font::LABEL)
                                                .color(if r.allow { theme::OK } else { theme::DANGER }),
                                        );
                                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                            if ui.add_enabled(writable, Button::new(RichText::new(tr("撤销", "Revoke")).size(theme::font::SMALL).color(theme::DANGER)).fill(theme::FIELD)).clicked() {
                                                cmd = Some(Cmd::PrivacySet { app: r.app.clone(), allow: None });
                                            }
                                            let flip = if r.allow { tr("改为拦截", "Change to block") } else { tr("改为允许", "Change to allow") };
                                            if ui.add_enabled(writable, Button::new(RichText::new(flip).size(theme::font::SMALL).color(theme::TEXT)).fill(theme::FIELD)).clicked() {
                                                cmd = Some(Cmd::PrivacySet { app: r.app.clone(), allow: Some(!r.allow) });
                                            }
                                        });
                                    });
                                }
                            });
                    });
            });
        if let Some(c) = cmd {
            self.send(ui.ctx(), c);
        }
    }

    pub(super) fn sensors_view(&mut self, ui: &mut Ui) {
        let snap = &self.snap;
        let now = crate::model::now_unix();
        let active_total = snap.sensors.iter().filter(|s| s.active).count();
        egui::CentralPanel::no_frame()
            .frame(
                Frame::NONE
                    .fill(theme::BG)
                    .inner_margin(Margin::symmetric(14, 10)),
            )
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(tr("传感器活动", "Sensor activity")).size(theme::font::TITLE).color(theme::TEXT));
                    ui.add_space(8.0);
                    let (txt, color) = if active_total > 0 {
                        (crate::tfmt!("{active_total} 个正在使用", "{active_total} in use"), theme::WARN)
                    } else if snap.sensors.is_empty() {
                        (tr("未检测到使用记录", "No usage records detected").to_string(), theme::FAINT)
                    } else {
                        (tr("当前没有应用在用", "No app is using it right now").to_string(), theme::OK)
                    };
                    ui.label(RichText::new(txt).size(theme::font::SMALL).color(color));
                });
                ui.add_space(2.0);
                ui.label(
                    RichText::new(
                        tr("数据源：CapabilityAccessManager ConsentStore（只记录最近一次使用）", "Source: CapabilityAccessManager ConsentStore (last use only)"),
                    )
                    .size(theme::font::TINY)
                    .color(theme::FAINT),
                );
                ui.add_space(4.0);
                ui.separator();
                ui.add_space(6.0);
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        sensor_card(ui, crate::model::SensorKind::Camera, snap, now);
                        ui.add_space(8.0);
                        sensor_card(ui, crate::model::SensorKind::Microphone, snap, now);
                        ui.add_space(8.0);
                        sensor_card(ui, crate::model::SensorKind::Location, snap, now);
                        ui.add_space(8.0);
                        accelerometer_card(ui, snap);
                        ui.add_space(8.0);
                        sensor_history_card(ui, snap, now);
                    });
            });
    }

    pub(super) fn top_bar(&mut self, ui: &mut Ui) {
        egui::Panel::top("bar")
            .exact_size(54.0)
            .frame(
                Frame::NONE
                    .fill(theme::DOCK)
                    .inner_margin(Margin::symmetric(14, 8))
                    .stroke(Stroke::new(1.0, theme::SEP)),
            )
            .show(ui, |ui| {
                // 敏感端口是真实监听数据，但只作为筛选条件，不再当成一个孤立的红色提示。
                // 计数口径：在当前搜索/「有流量」/「他人」过滤之后，数「应用行」，
                // 不数端口——一个 System 进程同时监听 139 + 445，只会在列表里出现一行。
                let q_now = self.query.trim().to_lowercase();
                let mut risky: Vec<(u16, &'static str)> = Vec::new();
                let mut sensitive_apps = 0usize;
                for a in &self.snap.apps {
                    if !matches_filter(a, &q_now, self.only_active, self.owner) {
                        continue;
                    }
                    let mut hit = false;
                    for p in &a.listen_ports {
                        if let Some(label) = crate::risk::high_risk_label(*p) {
                            risky.push((*p, label));
                            hit = true;
                        }
                    }
                    if hit {
                        sensitive_apps += 1;
                    }
                }
                risky.sort_by_key(|(p, _)| *p);
                risky.dedup_by_key(|(p, _)| *p);
                // 没有敏感应用时，筛选条件自动失效，避免列表被一个看不见的开关清空。
                if sensitive_apps == 0 {
                    self.only_sensitive = false;
                }
                let risky_hint = if sensitive_apps == 0 {
                    String::new()
                } else {
                    let ports: Vec<u16> = risky.iter().map(|(p, _)| *p).collect();
                    crate::tfmt!(
                        "本机 {} 个应用正在监听 {} 个服务端口（不代表外网可达，入站是否放行取决于防火墙）：\n{}",
                        "{} apps listen on {} service ports (not necessarily reachable externally; inbound depends on the firewall):\\n{}",
                        sensitive_apps,
                        risky.len(),
                        crate::risk::describe_grouped(&ports)
                    )
                };

                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(crate::tfmt!("{} 个应用联网", "{} apps online", self.snap.apps.len()))
                            .size(theme::font::SECTION)
                            .strong()
                            .color(theme::TEXT),
                    );

                    ui.add_space(12.0);
                    ui.add(
                        egui::TextEdit::singleline(&mut self.query)
                            .hint_text(tr("搜应用 / 厂商 / 用户", "Search app / publisher / user"))
                            .desired_width(190.0)
                            .font(egui::TextStyle::Body),
                    );
                    // 账户筛选是单选：全部 / 系统 / 用户 / 应用（Demo 的 .seg 分段控件）
                    let owners: [(&str, OwnerFilter); 4] = [
                        (tr("全部", "All"), OwnerFilter::All),
                        (tr("系统", "System"), OwnerFilter::System),
                        (tr("用户", "User"), OwnerFilter::User),
                        (tr("应用", "App"), OwnerFilter::App),
                    ];
                    let opts: Vec<(&str, bool)> = owners
                        .iter()
                        .map(|(l, v)| (*l, self.owner == *v))
                        .collect();
                    if let Some(i) = seg_group(ui, &opts) {
                        self.owner = owners[i].1;
                    }

                    // 独立开关：有流量、只看敏感应用
                    ui.add_space(8.0);
                    filter_chip(ui, tr("有流量", "Active"), &mut self.only_active);
                    if sensitive_apps > 0 {
                        let label = crate::tfmt!("服务端口 {}", "Service port {}", sensitive_apps);
                        filter_chip_hint(ui, &label, &mut self.only_sensitive, Some(&risky_hint));
                    }

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        // 统计用「规则数」而不是「当前生效数」：
                        // 应用没开着时规则还在，数字不该跟着跳。
                        if self.snap.rule_count > 0 {
                            let stale = matches!(self.feed, Feed::Disconnected | Feed::Connecting);
                            let label = if stale { tr("旧规则数", "Last rule count") } else { tr("拦截规则", "Block rules") };
                            ui.label(
                                RichText::new(format!("{label} {} ", self.snap.rule_count))
                                    .size(theme::font::SMALL)
                                    .color(theme::WARN),
                            )
                            .on_hover_text(if stale {
                                tr("来自最后一次快照，不代表当前规则状态。", "From the last snapshot, not the current rule state.")
                            } else {
                                tr("统计规则数，不是 WFP 拦截次数。", "Counts rules, not connections blocked by WFP.")
                            });
                        }

                        if self.feed == Feed::Disconnected
                            && ui.add(Button::new(RichText::new(tr("重连服务", "Reconnect")).size(theme::font::MONO))
                                .min_size(vec2(88.0, 24.0))).clicked()
                        {
                            self.reconnect_now(ui.ctx());
                            ui.ctx().request_repaint();
                        }
                    });
                });
            });
    }

    /// 手动重连服务，不等退避计时。GUI 本身永远不提权。
    pub(super) fn reconnect_now(&mut self, ctx: &egui::Context) {
        if self.feed != Feed::Disconnected || self.quitting {
            return;
        }
        self.reconnect_tries = self.reconnect_tries.saturating_add(1);
        match Helper::connect(ctx) {
            Ok(h) => {
                self.helper = Some(h);
                self.feed = Feed::Connecting;
                self.reconnect_at = None;
                self.link_error = None;
                self.notice = None;
            }
            Err(e) => {
                self.queue_reconnect();
                self.link_error = Some(e);
            }
        }
    }

    pub(super) fn bottom_bar(&mut self, ui: &mut Ui) {
        egui::Panel::bottom("status")
            .exact_size(28.0)
            // 右边距取 12：和右侧详情卡的 inner_margin(12) 一致，
            // 底栏最右边的方向控件才会和上面 terminal 窗体的右边框落在同一条竖线上。
            .frame(Frame::NONE.fill(theme::BG).inner_margin(Margin {
                left: 14,
                right: 12,
                top: 4,
                bottom: 4,
            }))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    let (dot, dot_color) = self.status_label();
                    let hint = match self.feed {
                        Feed::Disconnected => self.link_error.as_deref().unwrap_or(tr("服务连接已断开", "The service connection has closed")),
                        Feed::Connecting => tr("等待本次连接的第一份快照", "Waiting for this connection's first snapshot"),
                        Feed::ReadOnly => tr("服务没有权限修改 WFP 规则", "The service cannot change WFP rules"),
                        Feed::Demo => tr("显示模拟流量，不连接服务", "Simulated traffic; no service connection"),
                        Feed::Live => tr("显示实时快照，可修改规则", "Live snapshots; rule changes available"),
                    };
                    ui.label(RichText::new(dot).size(theme::font::SMALL).color(dot_color)).on_hover_text(hint);
                    ui.label(RichText::new("·").size(theme::font::SMALL).color(theme::FAINT));

                    // 操作反馈不覆盖连接状态灯。
                    let (msg, color) = if let Some((m, c)) = &self.notice {
                        (m.clone(), *c)
                    } else if !self.pending_rules.is_empty() {
                        (tr("已下发，等待服务确认", "Request sent; awaiting confirmation").into(), theme::WARN)
                    } else if let Some(e) = self.snap.error.as_ref().filter(|_| matches!(self.feed, Feed::Live | Feed::ReadOnly)) {
                        (format!("{}: {e}", tr("采集异常", "Collection error")), theme::DANGER)
                    } else {
                        let status = match self.feed {
                            Feed::Disconnected => tr("自动重连", "Auto-retry"),
                            Feed::Connecting => tr("等待快照", "Waiting for data"),
                            Feed::Demo => tr("模拟流量", "Simulated traffic"),
                            Feed::ReadOnly => tr("仅观测", "Monitoring only"),
                            Feed::Live => tr("实时观测", "Live monitoring"),
                        };
                        (status.into(), theme::DIM)
                    };
                    ui.add(
                        egui::Label::new(RichText::new(&msg).size(theme::font::SMALL).color(color)).truncate(),
                    );

                    // 右：固定说明
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(
                            RichText::new(tr("天网哨兵 · 观测与按应用拦截", "Skynet Firewall · Monitor and block apps"))
                                .size(theme::font::SMALL)
                                .color(theme::FAINT),
                        );
                    });
                });
            });
    }

    /// 表头上方的全机流量总览。高度 116、宽度与列表同宽（对齐 Demo 的 .traffic-card）——
    /// 一眼看到「整机现在多忙、什么时候起过峰」，再往下看是哪个应用干的。
    pub(super) fn traffic_panel(&mut self, ui: &mut Ui) {
        let width = ui.available_width();
        let (rect, _) = ui.allocate_exact_size(vec2(width, 116.0), Sense::hover());
        let p = ui.painter().clone();

        // 底色 + 底边（Demo：background #1b1e1b；border-bottom #343a34）
        p.rect_filled(rect, 0.0, theme::CHART_BG);
        p.rect_stroke(
            rect,
            0.0,
            Stroke::new(1.0, theme::CHART_BORDER),
            StrokeKind::Inside,
        );

        // 网格 + 波形铺满整卡，标题叠在上面（Demo 的 SVG 也铺满整卡）。
        traffic_chart(&p, rect, &self.total.up, &self.total.down);

        let cur_up = self.total.up.last().copied().unwrap_or(0.0);
        let cur_down = self.total.down.last().copied().unwrap_or(0.0);
        let up = human_rate(cur_up);
        let down = human_rate(cur_down);

        p.text(
            pos2(rect.left() + 14.0, rect.top() + 8.0),
            Align2::LEFT_TOP,
            tr("全机流量 · 近 1 分钟", "All traffic · last minute"),
            FontId::proportional(theme::font::BODY),
            theme::TEXT,
        );
        let rate_y = rect.top() + 15.0;
        let up_text = format!("↑ {} {}", up.0, up.1);
        p.text(
            pos2(rect.left() + 146.0, rate_y),
            Align2::LEFT_CENTER,
            &up_text,
            FontId::monospace(theme::font::MONO),
            theme::UP,
        );
        let up_w = up_text.chars().count() as f32 * 7.0;
        let down_text = format!("↓ {} {}", down.0, down.1);
        p.text(
            pos2(rect.left() + 146.0 + up_w + 14.0, rate_y),
            Align2::LEFT_CENTER,
            &down_text,
            FontId::monospace(theme::font::MONO),
            theme::DOWN,
        );

        if self.total.up.len() < 10 {
            p.text(
                pos2(rect.left() + 14.0, rect.top() + 40.0),
                Align2::LEFT_TOP,
                tr("采集中…", "Collecting…"),
                FontId::proportional(theme::font::TINY),
                theme::SEP,
            );
        }
    }
}
