//! 详情卡：应用信息、规则开关、传感器活动、连接终端。

use super::*;

impl Sentinel {
    pub(super) fn detail(&mut self, ui: &mut Ui) {
        if !self.detail_open {
            return;
        }
        let Some(sel) = self.selected.clone() else {
            return;
        };
        let Some(app) = self.snap.apps.iter().find(|a| a.key == sel).cloned() else {
            return;
        };
        let writable = self.rule_actions_available();
        let demo = self.feed == Feed::Demo;
        let stale = matches!(self.feed, Feed::Connecting | Feed::Disconnected);
        let (primary, _) = rule_actions(&app);
        let (switch_on, pending) = self.rule_switch_state(&app);
        let mut close_req = false;
        let mut rule_req = None;
        let mut kill_req = false;
        let mut pref = self.priv_ui.get(&app.key).copied().unwrap_or_default();
        let mut pref_changed = false;
        egui::Panel::right("detail")
            .exact_size(332.0)
            .resizable(false)
            .frame(
                Frame::NONE
                    .fill(theme::ROW)
                    // 面板自身不再留内边距：各分区（滚动区/动作/终端）自己管自己的
                    // 边距，否则终端会被面板边距二次内缩，左右下都对不上 Demo。
                    .inner_margin(Margin {
                        left: 0,
                        right: 0,
                        top: 0,
                        bottom: 0,
                    })
                    .stroke(Stroke::new(1.0, theme::SEP)),
            )
            .show(ui, |ui| {
                // 上半区固定 280px：可选项多了在内部滚动，分割线不跟着上下跑。
                let top_h = (ui.available_height() - DETAIL_BOTTOM_RESERVED).max(120.0);
                egui::ScrollArea::vertical()
                    .id_salt("detail_top")
                    .max_height(top_h)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        // Demo 的 .detail-scroll：padding 16px 12px 16px 16px（上/右/下/左）。
                        Frame::NONE
                            .inner_margin(Margin {
                                left: 16,
                                right: 12,
                                top: 16,
                                bottom: 16,
                            })
                            .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.add(
                                egui::Label::new(
                                    RichText::new(&app.name).size(theme::font::LARGE).color(theme::TEXT),
                                )
                                .truncate(),
                            );
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                // 手绘的关闭叉（Demo 的 .icon-btn 24×24）：不依赖任何字形，跨平台一致
                                let (rect, resp) =
                                    ui.allocate_exact_size(vec2(24.0, 24.0), Sense::click());
                                let c = if resp.hovered() {
                                    theme::TEXT
                                } else {
                                    theme::FAINT
                                };
                                if resp.hovered() {
                                    ui.painter().rect_filled(rect, CornerRadius::same(4), theme::FIELD);
                                    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                                }
                                let r = rect.shrink(7.0);
                                let stroke = Stroke::new(1.4, c);
                                ui.painter()
                                    .line_segment([r.left_top(), r.right_bottom()], stroke);
                                ui.painter()
                                    .line_segment([r.right_top(), r.left_bottom()], stroke);
                                if resp.clicked() {
                                    close_req = true;
                                }
                            });
                        });
                        ui.add_space(2.0);
                        let sub = format!("{} · {}", crate::i18n::localize_service_text(&app.vendor), app.user);
                        ui.horizontal(|ui| {
                            let (label, fg, base) = kind_style(app.kind);
                            egui::Frame::NONE
                                .fill(base.gamma_multiply(0.12))
                                .corner_radius(CornerRadius::same(3))
                                .inner_margin(Margin::symmetric(5, 1))
                                .show(ui, |ui| {
                                    ui.label(RichText::new(label).size(theme::font::LABEL).color(fg));
                                });
                            if app.blocked {
                                egui::Frame::NONE
                                    .fill(theme::DANGER.gamma_multiply(0.16))
                                    .corner_radius(CornerRadius::same(3))
                                    .inner_margin(Margin::symmetric(5, 1))
                                    .show(ui, |ui| {
                                        ui.label(
                                            RichText::new(tr("已拦截", "Blocked")).size(theme::font::TINY).color(theme::DANGER),
                                        );
                                    });
                            }
                            ui.add(
                                egui::Label::new(
                                    RichText::new(&sub).size(theme::font::SMALL).color(theme::FAINT),
                                )
                                .truncate(),
                            )
                            .on_hover_text(&sub);
                        });

                        // 系统服务/核心进程必须写清楚在干什么，避免“看着眼生就关掉”。
                        let role = crate::procdesc::describe(&app.exe, app.kind);
                        if !role.role.is_empty() {
                            ui.add_space(6.0);
                            ui.label(RichText::new(tr("作用", "Effect")).size(theme::font::LABEL).color(theme::FAINT));
                            ui.add(
                                egui::Label::new(
                                    RichText::new(role.role).size(theme::font::LABEL).color(theme::DIM),
                                )
                                .wrap(),
                            );
                        }
                        if let Some(warning) = role.warning {
                            ui.add_space(4.0);
                            ui.add(
                                egui::Label::new(
                                    RichText::new(format!("⚠ {warning}")).size(theme::font::LABEL).color(
                                        if role.critical {
                                            theme::DANGER
                                        } else {
                                            theme::WARN
                                        },
                                    ),
                                )
                                .wrap(),
                            );
                        }

                        ui.add_space(10.0);
                        kv_sep(ui);
                        let vendor_text = if app.vendor == "未知" {
                            "—".to_string()
                        } else {
                            crate::i18n::localize_service_text(&app.vendor).into_owned()
                        };
                        kv(ui, tr("发布者", "Publisher"), &vendor_text);
                        kv(ui, tr("可执行文件", "Executable"), &short_exe(&app.exe));
                        kv(
                            ui,
                            tr("用户", "User"),
                            if app.user.is_empty() {
                                tr("无法读取（受保护进程）", "Unreadable (protected process)")
                            } else {
                                &app.user
                            },
                        );
                        rule_status(ui, &app, demo, stale);
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(tr("范围：应用双向连接", "Scope: both directions")).size(theme::font::SMALL).color(theme::FAINT));
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                let can_toggle = (writable || demo) && !pending && primary != RuleAction::RetryUnblock;
                                if ui.add_enabled_ui(can_toggle, |ui| intent_switch(ui, switch_on)).inner {
                                    rule_req = Some(if switch_on { RuleAction::Unblock } else { RuleAction::Block });
                                }
                                if pending {
                                    ui.label(RichText::new(tr("确认中", "Confirming…")).size(theme::font::SMALL).color(theme::WARN));
                                }
                            });
                        });
                        if app.rule_state.as_ref().is_some_and(|s| s.error.is_some())
                            && matches!(primary, RuleAction::RetryBlock | RuleAction::RetryUnblock)
                            && ui.add_enabled_ui(writable && !pending, |ui| primary.button(ui)).inner
                        {
                            rule_req = Some(primary);
                        }
                        if !app.blocked {
                            ui.horizontal(|ui| {
                                ui.label(RichText::new(tr("长连接", "Long conn")).size(theme::font::SMALL).color(theme::FAINT));
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    let mut on = pref.long_conn;
                                    if ui.add_enabled_ui(writable || demo, |ui| toggle_switch(ui, &mut on)).inner {
                                        pref.long_conn = on;
                                        pref_changed = true;
                                    }
                                    ui.label(
                                        RichText::new(if pref.long_conn { tr("后台长连接", "Background long conn") } else { tr("已禁止", "Blocked") })
                                            .size(theme::font::SMALL)
                                            .color(if pref.long_conn { theme::DIM } else { theme::FAINT }),
                                    );
                                });
                            });
                            ui.horizontal(|ui| {
                                ui.label(RichText::new(tr("上行", "Up")).size(theme::font::SMALL).color(theme::FAINT));
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    let mut on = pref.upload_allowed;
                                    if ui.add_enabled_ui(writable || demo, |ui| toggle_switch(ui, &mut on)).inner {
                                        pref.upload_allowed = on;
                                        pref_changed = true;
                                    }
                                    ui.label(
                                        RichText::new(if pref.upload_allowed { tr("允许上传", "Upload allowed") } else { tr("已禁止上传", "Upload blocked") })
                                            .size(theme::font::SMALL)
                                            .color(if pref.upload_allowed { theme::DIM } else { theme::DANGER }),
                                    );
                                });
                            });
                            if pref.upload_allowed {
                                ui.horizontal(|ui| {
                                    ui.label(RichText::new(tr("上行限速", "Upload limit")).size(theme::font::SMALL).color(theme::FAINT));
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        let mut on = pref.upload_limit.is_some();
                                        if ui.add_enabled_ui(writable || demo, |ui| toggle_switch(ui, &mut on)).inner {
                                            pref.upload_limit = if on { Some(10) } else { None };
                                            pref_changed = true;
                                        }
                                        ui.label(
                                            RichText::new(match pref.upload_limit {
                                                Some(r) => crate::tfmt!("限速 {r} KB/s", "Limit {r} KB/s"),
                                                None => tr("不限速", "No limit").into(),
                                            })
                                            .size(theme::font::SMALL)
                                            .color(if pref.upload_limit.is_some() { theme::DIM } else { theme::FAINT }),
                                        );
                                    });
                                });
                                if pref.upload_limit.is_some() {
                                    ui.horizontal(|ui| {
                                        ui.add_space(2.0);
                                        ui.spacing_mut().item_spacing.x = 5.0;
                                        for r in [1u32, 10, 50] {
                                            let active = pref.upload_limit == Some(r);
                                            if limit_chip(ui, &format!("{r} KB/s"), active) {
                                                pref.upload_limit = Some(r);
                                                pref_changed = true;
                                            }
                                        }
                                    });
                                    ui.label(
                                        RichText::new(tr("仅限制上行带宽；握手、ACK 与下行不受影响", "Limits upload bandwidth only; handshakes, ACKs and downloads are unaffected"))
                                            .size(theme::font::TINY)
                                            .color(theme::FAINT),
                                    );
                                }
                            }
                        }
                        // 进程行：PID 右侧直接放「关闭进程」开关（两步确认，见 kill_confirm）。
                        {
                            let confirming = self
                                .kill_confirm
                                .as_ref()
                                .map(|(k, t)| k == &app.key && *t > std::time::Instant::now())
                                .unwrap_or(false);
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 10.0;
                                // 标签列与 kv 同宽（78px），值左对齐。
                                let (lrect, _) = ui.allocate_exact_size(vec2(78.0, 16.0), Sense::hover());
                                ui.painter().text(
                                    lrect.left_center(),
                                    Align2::LEFT_CENTER,
                                    tr("进程", "Process"),
                                    FontId::proportional(theme::font::SMALL),
                                    theme::FAINT,
                                );
                                let text = crate::tfmt!("{} 个 · PID {}", "{} · PID {}", app.pids.len(), pid_list(&app.pids));
                                ui.add(
                                    egui::Label::new(RichText::new(&text).size(theme::font::SMALL).color(theme::DIM))
                                        .truncate(),
                                )
                                .on_hover_text(&text);
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    if ui.add_enabled_ui(writable, |ui| kill_switch(ui, confirming)).inner {
                                        kill_req = true;
                                    }
                                });
                            });
                        }
                        kv_sep(ui);
                        kv(ui, tr("累计上行", "Total up"), &human_bytes(app.total_up));
                        kv(ui, tr("累计下行", "Total down"), &human_bytes(app.total_down));
                            });
                    }); // detail_top

                ui.add_space(12.0);
                ui.separator();
                ui.add_space(6.0);

                let demo_term = self.feed == Feed::Demo;
                // 页签上的计数看当前连接数；终端里显示的是滚动回溯的日志行。
                let (mut tcp_n, mut udp_n) = (0usize, 0usize);
                if !app.blocked {
                    for c in &app.conn_list {
                        if c.proto == "tcp" {
                            tcp_n += 1;
                        } else {
                            udp_n += 1;
                        }
                    }
                }
                let shown_lines = self.terminal_history.lines(&app, self.conn_tab, demo_term);

                // 终端窗体：头部（TCP/UDP 开关 + 方向灯）和连接行包在同一块绿底里，
                // 对齐 Demo 的 .terminal-panel（head 和 body 一起）。
                const TERM_HEAD_BODY_GAP: f32 = 6.0;
                // Demo 的 .term-body 固定 148px；连接行填满这个高度，不再吃剩余高度。
                const TERM_BODY_H: f32 = 148.0;

                let mut new_tab: Option<ConnTab> = None;
                let mut toggle_dir: Option<Dir> = None;
                terminal_frame().show(ui, |ui| {
                    // 头部：TCP/UDP 分段开关占一半宽，两盏方向灯各占四分之一（2fr 1fr 1fr）。
                    let head_w = ui.available_width();
                    let gap = 5.0;
                    let seg_w = (head_w - 2.0 * gap) * 0.5;
                    let dir_w = (head_w - 2.0 * gap) * 0.25;
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = gap;
                        if let Some(t) = proto_switch(ui, self.conn_tab, tcp_n, udp_n, seg_w) {
                            new_tab = Some(t);
                        }
                        let now = std::time::Instant::now();
                        let fixed = self.blink_fixed;
                        let up = if fixed > 0.0 {
                            fixed
                        } else {
                            blink_level(self.up_blink, now)
                        };
                        let down = if fixed > 0.0 {
                            fixed
                        } else {
                            blink_level(self.down_blink, now)
                        };
                        let observed = demo_term || self.conn_tab == ConnTab::Tcp;
                        if term_dir_button(ui, Dir::Up, self.conn_dirs.up, TERM_UP, observed.then_some(up), dir_w) {
                            toggle_dir = Some(Dir::Up);
                        }
                        if term_dir_button(ui, Dir::Down, self.conn_dirs.down, TERM_DOWN, observed.then_some(down), dir_w) {
                            toggle_dir = Some(Dir::Down);
                        }
                    });
                    ui.add_space(TERM_HEAD_BODY_GAP);

                    let empty_hint = match self.conn_tab {
                        ConnTab::Tcp => tr("  没有 tcp 连接", "  no tcp connections"),
                        ConnTab::Udp => tr("  没有 udp 连接", "  no udp connections"),
                    };

                    // 连接行填满固定 148px 的 body（绿底由外层 terminal_frame 提供）。
                    // allocate_ui 只按内容实际高度分配，会塌缩；改用 allocate_exact_size
                    // 硬卡 148px，再 scope 进去画内容。
                    let full_w = ui.available_width();
                    let (body_rect, _) =
                        ui.allocate_exact_size(vec2(full_w, TERM_BODY_H), Sense::hover());
                    ui.scope_builder(
                        egui::UiBuilder::new().max_rect(body_rect),
                        |ui| {
                            if shown_lines.is_empty() {
                                ui.label(
                                    RichText::new(empty_hint)
                                        .monospace()
                                        .size(theme::font::SMALL)
                                        .color(MATRIX_DIM),
                                );
                            } else if shown_lines.len() as f32 * CONN_ROW_H <= TERM_BODY_H {
                                // 不足一屏：demo 和真实数据都把留白放上面。
                                ui.spacing_mut().item_spacing.y = 0.0;
                                let pad = (TERM_BODY_H - shown_lines.len() as f32 * CONN_ROW_H).max(0.0);
                                ui.add_space(pad);
                                for l in &shown_lines {
                                    conn_row(ui, &l.conn, self.conn_dirs);
                                }
                            } else {
                                // show_rows 只渲染可见范围：浏览器这种几百条连接的应用，
                                // 全量绘制的开销是每帧几千次文字绘制，虚拟化后只剩几十次。
                                egui::ScrollArea::vertical()
                                    .id_salt(("connterm", &app.key, self.conn_tab == ConnTab::Tcp))
                                    .auto_shrink([false, false])
                                    .stick_to_bottom(true)
                                    .show_rows(ui, CONN_ROW_H, shown_lines.len(), |ui, range| {
                                        for i in range {
                                            if let Some(l) = shown_lines.get(i) {
                                                conn_row(ui, &l.conn, self.conn_dirs);
                                            }
                                        }
                                    });
                            }
                        },
                    );
                });
                if let Some(t) = new_tab {
                    self.conn_tab = t;
                }
                if let Some(d) = toggle_dir {
                    match self.conn_dirs.toggle(d) {
                        Some(next) => self.conn_dirs = next,
                        None => self.notice = Some((tr("至少保留一个方向显示", "Keep at least one direction visible").into(), theme::WARN)),
                    }
                }
            });

        // 闭包内只置标志，动作在这里做：避免在 UI 闭包里反复借 self。
        if close_req {
            self.detail_open = false;
            self.kill_confirm = None;
        }
        if pref_changed {
            self.priv_ui.insert(app.key.clone(), pref);
        }
        if let Some(action) = rule_req {
            self.send(ui.ctx(), action.command(app.key.clone()));
        }
        if kill_req {
            self.request_kill(ui.ctx(), &app);
        }
    }
}
