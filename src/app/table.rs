//! 主列表：虚拟化进程表。

use super::*;

impl Sentinel {
    pub(super) fn table(&mut self, ui: &mut Ui) {
        ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
        let cols = layout_cols(ui.available_width());
        self.traffic_panel(ui);
        ui.add_space(6.0);
        if let Some(next) = header_row(ui, cols, self.sort_by) {
            self.sort_by = next;
            // 点「带宽」时把这一刻的数值冻下来：数字仍每秒刷新，行序不再跟着变。
            // 否则排序键是瞬时的，每秒重排一次，用户点按钮那一行已经移位了。
            self.rate_order = if next == SortBy::Rate {
                self.snap
                    .apps
                    .iter()
                    .map(|a| (a.key.clone(), a.bps()))
                    .collect()
            } else {
                HashMap::new()
            };
        }

        let mut clicked_row: Option<String> = None;
        let writable = self.rule_actions_available();
        // 右键菜单只置标志，动作在循环外做，避免借 self 的 UI 闭包里再借一次。
        let mut ctx_rule = None;
        let mut ctx_kill: Option<String> = None;
        let mut ctx_priv: Option<(String, u8)> = None;

        // 三个筛子：搜索词（名字/厂商/用户）、有流量、只看他人。
        // 过滤只影响显示，不影响采集与拦截状态。
        let q = self.query.trim().to_lowercase();
        let visible = visible_apps(
            &self.snap.apps,
            &q,
            self.only_active,
            self.owner,
            self.only_sensitive,
            self.sort_by,
            &self.rate_order,
        );

        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show_rows(ui, ROW_H, visible.len(), |ui, rows| {
                if visible.is_empty() {
                    ui.add_space(28.0);
                    ui.vertical_centered(|ui| {
                        let msg = if !self.snap.apps.is_empty() {
                            tr("没有匹配的应用（清掉筛选试试）", "No matching apps (try clearing filters)")
                        } else {
                            match self.feed {
                                Feed::Disconnected if self.sampled_at.is_none() => tr("服务未连接：请确认天网哨兵服务已安装并启动", "Service offline. Check that Skynet Firewall is installed and running."),
                                Feed::Connecting => tr("等待服务快照…", "Waiting for service data…"),
                                Feed::Disconnected => tr("最后一次快照没有联网进程", "No networked processes in the last snapshot"),
                                _ => tr("当前没有联网进程", "No networked processes"),
                            }
                        };
                        ui.label(RichText::new(msg).size(theme::font::BODY).color(theme::FAINT));
                    });
                    return;
                }

                for idx in rows {
                    let app = visible[idx];
                    if !app.exe.is_empty() && !self.app_icons.contains_key(&app.exe) {
                        let tex = extract_exe_icon(&app.exe).map(|img| {
                            ui.ctx().load_texture(&app.exe, img, egui::TextureOptions::LINEAR)
                        });
                        self.app_icons.insert(app.exe.clone(), tex);
                    }
                    let sel = self.selected.as_deref() == Some(app.key.as_str());
                    let (rect, _) =
                        ui.allocate_exact_size(vec2(ui.available_width(), ROW_H), Sense::hover());

                    // 行底色对齐 Demo：默认透明露底，选中 / 阻断（含叠加）才有底色。
                    let bg = if sel && app.blocked {
                        Some(theme::ROW_BLOCKED_SEL)
                    } else if sel {
                        Some(theme::ROW_SEL)
                    } else if app.blocked {
                        Some(theme::ROW_BLOCKED)
                    } else {
                        None
                    };
                    if let Some(bg) = bg {
                        ui.painter().rect_filled(rect, 0.0, bg);
                    }
                    // 底边线：Demo 的 .trow 每行都有 border-bottom #303430。
                    ui.painter().line_segment(
                        [pos2(rect.left(), rect.bottom()), pos2(rect.right(), rect.bottom())],
                        Stroke::new(1.0, theme::ROW_LINE),
                    );
                    if sel {
                        // 选中行左缘 2px 内阴影（Demo：inset 2px 0 0 var(--green)）。
                        ui.painter().rect_filled(
                            Rect::from_min_size(rect.min, vec2(2.0, rect.height())),
                            0.0,
                            theme::GREEN,
                        );
                    }

                    // 整行可点：列表只负责选，操控在右侧详情卡里
                    let row_resp = ui.interact(rect, ui.id().with(("row", &app.key)), Sense::click());
                    if row_resp.hovered() && !sel {
                        ui.painter().rect_filled(rect, 0.0, theme::ROW_HOVER);
                    }
                    let was_clicked = row_resp.clicked();
                    // 行是自绘的；补一个可选中的语义，键盘/读屏才知道这是一行应用。
                    row_resp.widget_info(|| {
                        egui::WidgetInfo::selected(
                            egui::WidgetType::SelectableLabel,
                            true,
                            sel,
                            format!("{} · {} · {}", app.name, crate::i18n::localize_service_text(&app.vendor), app.user),
                        )
                    });
                    // 右键：与详情卡同一套动作和视觉（图标 + 中文 + 竖线分组）。
                    let confirming = self
                        .kill_confirm
                        .as_ref()
                        .map(|(k, t)| k == &app.key && *t > std::time::Instant::now())
                        .unwrap_or(false);
                    row_resp.context_menu(|ui| {
                        ui.set_min_width(150.0);
                        ui.spacing_mut().item_spacing.y = 6.0;
                        let stale = matches!(self.feed, Feed::Connecting | Feed::Disconnected);
                        rule_status(ui, app, self.feed == Feed::Demo, stale);
                        ui.separator();
                        if !writable {
                            ui.disable();
                        }
                        let (primary, secondary) = rule_actions(app);
                        let pending = self.pending_rules.contains_key(&app.key);
                        if pending {
                            ui.label(RichText::new(tr("确认中", "Confirming…")).color(theme::WARN));
                        }
                        ui.add_enabled_ui(!pending, |ui| {
                            for action in std::iter::once(primary).chain(secondary) {
                                if action.button(ui) {
                                    ctx_rule = Some((app.key.clone(), action));
                                    ui.close();
                                }
                            }
                        });
                        // 上下两项之间用一条横向分割线分组。
                        ui.separator();
                        let (ktext, kfg) = if confirming {
                            (tr("确认关闭", "Confirm close"), theme::DANGER)
                        } else {
                            (tr("关闭进程", "End process"), theme::WARN)
                        };
                        if action_button(
                            ui,
                            ActionIcon::Power,
                            ktext,
                            kfg,
                            tr("强制结束该应用的进程（不可撤销）", "Force this app to quit; cannot be undone"),
                        ) {
                            ctx_kill = Some(app.key.clone());
                            ui.close();
                        }
                        ui.separator();
                        let pu = self.priv_ui.get(&app.key).copied().unwrap_or_default();
                        let (ul, uf) = if pu.upload_allowed {
                            (tr("禁止上传", "Block upload"), theme::WARN)
                        } else {
                            (tr("允许上传", "Upload allowed"), theme::DIM)
                        };
                        if action_button(ui, ActionIcon::Ban, ul, uf, tr("切换上传权限", "Toggle upload permission")) {
                            ctx_priv = Some((app.key.clone(), 0));
                            ui.close();
                        }
                        if pu.upload_allowed {
                            let (ll, lf) = if pu.upload_limit.is_some() {
                                (tr("取消上行限速", "Remove upload limit"), theme::DIM)
                            } else {
                                (tr("上行限速 10 KB/s", "Upload limit 10 KB/s"), theme::DIM)
                            };
                            if action_button(ui, ActionIcon::Check, ll, lf, tr("切换上行限速", "Toggle upload limit")) {
                                ctx_priv = Some((app.key.clone(), 1));
                                ui.close();
                            }
                        }
                        let (cl, cf) = if pu.long_conn {
                            (tr("禁止长连接", "Block long connections"), theme::WARN)
                        } else {
                            (tr("允许长连接", "Allow long connections"), theme::DIM)
                        };
                        if action_button(ui, ActionIcon::Ban, cl, cf, tr("切换后台长连接", "Toggle background long connections")) {
                            ctx_priv = Some((app.key.clone(), 2));
                            ui.close();
                        }
                    });

                    // 列表行不弹 tooltip：右侧详情卡已经承担完整信息，
                    // 悬停弹窗会挡住相邻行、打断扫视。
                    if was_clicked {
                        clicked_row = Some(app.key.clone());
                    }

                    let base = rect.left();
                    let y = rect.center().y;

                    // 类型徽标独占第一列（38px），对齐 Demo 的 kind-badge 列。
                    kind_badge(ui, app.kind, base + cols.kind_x, y);

                    // 名字列：图标 + 名字 + 右侧的状态徽标（↑/链/麦摄位加）。
                    let name_left = base + cols.name_x;
                    let mut name_x = name_left;
                    // 他人进程：名字列最左加一个小圆点，图标随之右移。
                    if !app.mine {
                        ui.painter()
                            .circle_filled(pos2(name_x + 2.0, y), 2.6, theme::WARN);
                        name_x += 10.0;
                    }
                    name_x += app_icon(
                        ui,
                        self.app_icons.get(&app.exe).and_then(|t| t.as_ref()),
                        name_x,
                        y,
                    ) + 7.0;
                    // 监听敏感端口的应用名字用警示色，扫一眼就能挑出来。
                    let has_risk = app
                        .listen_ports
                        .iter()
                        .any(|p| crate::risk::high_risk_label(*p).is_some());
                    let name_color = if app.blocked {
                        theme::FAINT
                    } else if has_risk {
                        theme::DANGER
                    } else {
                        theme::TEXT
                    };
                    let name_text_w = (name_left + cols.name_w - name_x - 6.0).max(0.0);
                    cell_text(ui, name_x, y, name_text_w, &app.name, name_color, false, 12.0);
                    if !app.blocked {
                        // 收集所有行内状态徽标，从右往左画，多个之间用深灰「|」分隔。
                        let mut badges: Vec<(RowGlyph, Color32)> = Vec::new();
                        let pu = self.priv_ui.get(&app.key).copied().unwrap_or_default();
                        if !pu.upload_allowed {
                            badges.push((RowGlyph::Upload, theme::WARN));
                        } else if pu.upload_limit.is_some() {
                            badges.push((RowGlyph::Upload, theme::GLYPH_UPLOAD));
                        }
                        if app.conns > 1 {
                            badges.push((RowGlyph::Link, theme::GLYPH_LINK));
                        }
                        for s in &self.snap.sensors {
                            if s.app_name == app.name {
                                let (glyph, c) = match s.kind {
                                    crate::model::SensorKind::Microphone => {
                                        (RowGlyph::Mic, theme::WARN)
                                    }
                                    crate::model::SensorKind::Camera => {
                                        (RowGlyph::Camera, theme::DANGER)
                                    }
                                    crate::model::SensorKind::Location => {
                                        (RowGlyph::Location, theme::GLYPH_LOCATION)
                                    }
                                    crate::model::SensorKind::Accelerometer => {
                                        (RowGlyph::Accel, theme::GLYPH_ACCEL)
                                    }
                                };
                                badges.push((glyph, c));
                            }
                        }
                        let mut ix = name_left + cols.name_w - 6.0;
                        let icon = 20.0;
                        let n = badges.len();
                        for (i, (glyph, c)) in badges.iter().enumerate() {
                            let r = Rect::from_center_size(pos2(ix - icon / 2.0, y), vec2(icon, icon));
                            paint_row_glyph(ui.painter(), r, *glyph, *c);
                            ix -= icon;
                            if i < n - 1 {
                                // 深灰竖分隔线
                                ix -= 4.0;
                                ui.painter().line_segment(
                                    [pos2(ix + 1.0, y - 6.0), pos2(ix + 1.0, y + 6.0)],
                                    Stroke::new(1.0, theme::SEP),
                                );
                                ix -= 6.0;
                            }
                        }
                    }

                    cell_text(
                        ui,
                        base + cols.vendor_x,
                        y,
                        cols.vendor_w - 8.0,
                        if app.vendor == "未知" {
                            "—"
                        } else {
                            &app.vendor
                        },
                        theme::DIM,
                        false,
                        11.5,
                    );

                    // 表格里只显示账户名，域名在详情卡里给全；
                    // 否则每行都是同一个被截断的 "SKYNET-CLUB.."，纯噪音。
                    cell_text(
                        ui,
                        base + cols.user_x,
                        y,
                        cols.user_w - 8.0,
                        short_user(&app.user),
                        if app.mine { theme::DIM } else { theme::WARN },
                        false,
                        11.5,
                    );

                    // 端口 / 上行 / 下行 / 带宽：右对齐等宽，与 Demo 的 .cell-num 一致。
                    let ports = ports_text(app);
                    cell_num(ui, base + cols.port_x, y, cols.port_w - 6.0, &ports, theme::DIM);
                    let (up_v, up_u) = human_rate(app.up_bps);
                    let (dn_v, dn_u) = human_rate(app.down_bps);
                    let (bw_v, bw_u) = human_rate(app.bps());
                    cell_num(
                        ui,
                        base + cols.up_x,
                        y,
                        cols.up_w - 6.0,
                        &format!("{up_v} {up_u}"),
                        theme::DIM,
                    );
                    cell_num(
                        ui,
                        base + cols.down_x,
                        y,
                        cols.down_w - 6.0,
                        &format!("{dn_v} {dn_u}"),
                        theme::DIM,
                    );
                    cell_num(
                        ui,
                        base + cols.bw_x,
                        y,
                        cols.bw_w - 6.0,
                        &format!("{bw_v} {bw_u}"),
                        theme::TEXT,
                    );

                    let wave_rect = Rect::from_min_size(
                        pos2(base + cols.wave_x + 2.0, rect.top() + 5.0),
                        vec2(cols.wave_w - 8.0, ROW_H - 10.0),
                    );
                    match self.waves.get(&app.key) {
                        Some(w) if w.up.len() > 2 => {
                            sparkline(ui, wave_rect, &w.up, &w.down, app.blocked)
                        }
                        _ => {
                            ui.painter().text(
                                pos2(wave_rect.left(), wave_rect.center().y),
                                Align2::LEFT_CENTER,
                                tr("采样中…", "Sampling…"),
                                FontId::proportional(theme::font::TINY),
                                theme::SEP,
                            );
                        }
                    }

                    // 被阻断的行在波形右侧给一个极小的红点，滚动时也能扫到
                    if app.blocked {
                        ui.painter().circle_filled(
                            pos2(rect.right() - 12.0, rect.center().y),
                            3.0,
                            theme::DANGER,
                        );
                    }
                }
            });

        if let Some((key, action)) = ctx_rule {
            self.selected = Some(key.clone());
            self.user_picked = true;
            self.detail_open = true;
            self.send(ui.ctx(), action.command(key));
        }
        if let Some((key, kind)) = ctx_priv {
            let e = self.priv_ui.entry(key).or_default();
            match kind {
                0 => e.upload_allowed = !e.upload_allowed,
                1 => e.upload_limit = if e.upload_limit.is_some() { None } else { Some(10) },
                _ => e.long_conn = !e.long_conn,
            }
        }
        if let Some(key) = ctx_kill {
            if let Some(app) = self.snap.apps.iter().find(|a| a.key == key).cloned() {
                self.selected = Some(key);
                self.user_picked = true;
                self.detail_open = true;
                self.request_kill(ui.ctx(), &app);
            }
        }
        if let Some(key) = clicked_row {
            self.selected = Some(key);
            self.user_picked = true;
            self.detail_open = true;
        }
    }
}
