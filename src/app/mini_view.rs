//! 火柴盒（哨兵模式）：进入 / 离开、激活、窗口外壳同步。

use super::*;

impl Sentinel {
    /// 关窗口该干什么。有托盘就收进去，没托盘只能退出——
    /// 否则用户关了窗口却找不到任何入口回来。
    pub(super) fn close_action(&self) -> CloseAction {
        // 浮窗在的时候，关主窗口**一律**只是收起。
        //
        // 原来的判断是「没有托盘就当成真退出」——在浮窗出现之前这是对的（没托盘就没办法把窗口叫回来）。
        // 但浮窗本身就是「哨兵还在跑」的可见证据，此时点 × 却把整个防护关掉，等于骗人。
        // 真要退出：浮窗右键 →「退出天网哨兵」，或托盘菜单，或 Ctrl+Q。
        if self.quitting {
            CloseAction::Exit
        } else if self.tray.is_some() || self.mini_mode {
            CloseAction::Hide
        } else {
            CloseAction::Exit
        }
    }

    /// 处理托盘菜单与「第二个实例叫你」的信号。
    /// 火柴盒要显示的数据。全部从已有状态取：`self.total` 是全机波形，`self.snap.apps` 是当前应用。
    pub(super) fn mini_data(&self) -> crate::mini::MiniData {
        let up_now = self.total.up.last().copied().unwrap_or(0.0);
        let down_now = self.total.down.last().copied().unwrap_or(0.0);
        // 最忙那个只看真在传的（≥1 B/s），否则 30 个应用里会挑出个 0.4 B/s 的当tr("最忙", "Busiest")
        let top = self
            .snap
            .apps
            .iter()
            .filter(|a| a.bps() >= 1.0)
            .max_by(|a, b| a.bps().total_cmp(&b.bps()));
        // 上下行共用峰值归一化：各归一各的会让 1 KB/s 和 10 MB/s 都顶到天花板，没法比
        let (wave_up, wave_down) = crate::mini::normalize_pair(&self.total.up, &self.total.down);
        crate::mini::MiniData {
            up_bps: up_now,
            down_bps: down_now,
            sampled_at: match self.feed {
                Feed::Live | Feed::ReadOnly | Feed::Demo => self.sampled_at,
                Feed::Connecting | Feed::Disconnected => None,
            },
            top_name: top.map(|a| a.name.clone()).unwrap_or_default(),
            top_bps: top.map(|a| a.bps()).unwrap_or(0.0),
            top_is_down: top.map(|a| a.down_bps >= a.up_bps).unwrap_or(true),
            wave_up,
            wave_down,
            blocked: self.snap.rule_count as u64,
        }
    }

    /// 收成火柴盒：**同一个窗口**缩到 208×88。
    ///
    /// 为什么不用第二个窗口（三条都是踩出来的）：
    /// - Wayland 下独立窗口不能定位、不能置顶（协议层没有这两个能力），会被任何原生窗口盖住；
    /// - egui + wgpu 在多 viewport 下字体图集会越界，直接 panic；
    /// - 独立窗口的 `Minimized(false)` 还原不可靠，切回大窗时可能只剩空白。
    ///   缩放同一个窗口之后，这三个问题一起消失——窗口尺寸在 Wayland 是允许改的。
    pub(super) fn enter_mini(&mut self, ctx: &egui::Context) {
        if self.mini_mode {
            return;
        }
        let outer = ctx.input(|i| i.viewport().outer_rect);
        self.placement.enter(ctx.zoom_factor());
        self.big_outer = outer;
        self.big_size = ctx.input(|i| i.viewport().inner_rect.map(|r| r.size()));
        self.mini_mode = true;
        eprintln!("{}", crate::tfmt!("收进火柴盒：缩到 {}x{}，原外框 {:?}", "Collapse to matchbox: resize to {}x{}, outer rect {:?}", crate::mini::W,
            crate::mini::H,
            outer.map(|r| (r.min.x, r.min.y, r.width(), r.height()))));
        // 必须先放宽最小尺寸：启动时 min 是 980×520，不放开缩不到 208×88
        ctx.send_viewport_cmd(egui::ViewportCommand::MinInnerSize(egui::vec2(
            crate::mini::W,
            crate::mini::H,
        )));
        ctx.send_viewport_cmd(egui::ViewportCommand::MaxInnerSize(egui::vec2(
            crate::mini::W,
            crate::mini::H,
        )));
        ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(egui::vec2(
            crate::mini::W,
            crate::mini::H,
        )));
        if self.mini_pinned {
            ctx.send_viewport_cmd(egui::ViewportCommand::WindowLevel(
                egui::WindowLevel::AlwaysOnTop,
            ));
        }
        // 尺寸命令会触发重绘，但显式叫醒一次更稳：浮窗第一帧就自续 120ms 动画。
        ctx.request_repaint();
    }

    /// 从火柴盒弹回大窗。
    pub(super) fn leave_mini(&mut self, ctx: &egui::Context) {
        if !self.mini_mode {
            return;
        }
        self.mini_mode = false;
        let size = self.big_size.unwrap_or(egui::vec2(1180.0, 720.0));
        eprintln!("{}", crate::tfmt!("弹回大窗：窗口还原到 {}x{}", "Expand: restore window to {}x{}", size.x, size.y));
        ctx.send_viewport_cmd(egui::ViewportCommand::MaxInnerSize(egui::vec2(
            10000.0, 10000.0,
        )));
        ctx.send_viewport_cmd(egui::ViewportCommand::MinInnerSize(egui::vec2(
            980.0, 520.0,
        )));
        ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(size));
        // 弹回原位：小窗贴着右下角，不同时挪回去会变成「大窗出现在右下角」
        if let (None, Some(r)) = (self.placement.leave(), self.big_outer) {
            ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(r.min));
        }
        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        // 大窗不该钉在最上层
        ctx.send_viewport_cmd(egui::ViewportCommand::WindowLevel(
            egui::WindowLevel::Normal,
        ));
    }

    /// 火柴盒形态下的一帧：只画那三行。
    pub(super) fn draw_mini(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        if self.mini_drag_pending {
            self.mini_drag_pending = false;
            ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
        }
        let data = self.mini_data();
        let mut back = false;
        let mut drag_pending = false;
        egui::CentralPanel::no_frame()
            // 火柴盒不要外框：整块就是内容，深色底直接贴到窗口边。
            .frame(Frame::NONE.fill(crate::mini::MINI_BG))
            .show(ui, |ui| {
                let full = ui.max_rect();
                let rect = crate::mini::content_rect(full);
                // 无边框小窗没有标题栏，整块都可拖
                let drag = ui.interact(
                    full,
                    ui.id().with("mini_drag"),
                    if self.mini_pinned {
                        Sense::hover()
                    } else {
                        Sense::click_and_drag()
                    },
                );
                // 拖动：自己搬窗口四个理由——
                //   `ViewportCommand::StartDrag` 有 `has_focus()` 前提，图钉（置顶）一开就拿不到焦点，
                //   命令被静默丢弃，表现是「钉住之后拖不动」；
                //   而 `outer_rect` 在 X11 下不随窗口移动实时更新，拿它算位移会拖不动或乱跳。
                // 所以用「拖动起点 + 累计位移」：起点自己记，位移用 egui 给的累积值。
                // 钉住 = 位置锁定：此时整窗不响应拖动（Sense::hover 而不是 click_and_drag），
                // 想挪位置先点图钉解开。这样tr("钉住", "Pin")就有了明确的物理含义，
                // 而不是一个只管层级、拖一下就跑掉的开关。
                // 未钉住时的拖动交给窗口系统（xdg_toplevel.move / _NET_WM_MOVERESIZE）。
                //
                // 自己搬窗口不行：窗口一移动，指针相对窗口的位置马上变了，egui 认为指针已经
                // 离开控件、drag 当场中断——表现就是「拖不动」或者「动一下就撒手」。
                // StartDrag 由窗口系统 grab 指针，没有这个问题；唯一的前提是窗口要有焦点，
                // 所以先发 Focus，下一帧再发 StartDrag（见 draw_mini 开头）。
                if drag.drag_started() && self.mini_pinned {
                    eprintln!("{}", crate::tfmt!("钉子钉着，拖动被禁用（先点右上角图钉解开）", "Pinned: dragging disabled (click the pin at top-right to release)"));
                }
                if drag.drag_started() && !self.mini_pinned {
                    eprintln!("{}", crate::tfmt!("拖动开始", "Drag start"));
                    ui.ctx().send_viewport_cmd(egui::ViewportCommand::Focus);
                    drag_pending = true;
                }
                if drag.drag_stopped() {
                    eprintln!("{}", crate::tfmt!("拖动结束，窗口位置 {:?}", "Drag end, window pos {:?}", ui.ctx().input(|i| i.viewport().outer_rect).map(|r| r.min)));
                }
                let exp = ui.interact(
                    crate::mini::expand_rect(rect),
                    ui.id().with("expand"),
                    Sense::click(),
                );
                if exp.hovered() {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                }
                if exp.clicked() {
                    eprintln!("{}", crate::tfmt!("火柴盒：点了右上角的展开图标", "Matchbox: expand icon clicked"));
                    back = true;
                }
                let pin = ui.interact(
                    crate::mini::pin_rect(rect),
                    ui.id().with("pin"),
                    Sense::click(),
                );
                if pin.hovered() {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                }
                if pin.clicked() {
                    self.mini_pinned = !self.mini_pinned;
                    eprintln!("{}", crate::tfmt!("火柴盒：置顶{}", "Matchbox: always-on-top {}", if self.mini_pinned { tr("开", "on") } else { tr("关", "off") }));
                    ui.ctx()
                        .send_viewport_cmd(egui::ViewportCommand::WindowLevel(
                            if self.mini_pinned {
                                egui::WindowLevel::AlwaysOnTop
                            } else {
                                egui::WindowLevel::Normal
                            },
                        ));
                }
                // 键盘兜底：小窗有焦点时按 Esc 也能回去
                if ui.ctx().input(|i| i.key_pressed(egui::Key::Escape)) {
                    eprintln!("{}", crate::tfmt!("火柴盒：按了 Esc", "Matchbox: Esc pressed"));
                    back = true;
                }
                // 左上角 LOGO 用真实图标纹理（懒加载，跟标题栏同一张）。
                if self.icon_tex.is_none() {
                    self.icon_tex = Some(load_app_icon(ui.ctx()));
                }
                crate::mini::paint(
                    ui,
                    rect,
                    &data,
                    exp.hovered(),
                    pin.hovered(),
                    self.mini_pinned,
                    self.icon_tex.as_ref(),
                );
                let (status, tone) = match self.feed {
                    Feed::Demo => (tr("演示", "Demo"), theme::DIM),
                    Feed::Connecting if self.sampled_at.is_some() => (tr("连接中 · 旧数据", "Connecting · Stale"), theme::WARN),
                    Feed::Connecting => (tr("连接中", "Connecting"), theme::WARN),
                    Feed::Disconnected if self.sampled_at.is_some() => (tr("断线 · 旧数据", "Offline · Stale"), theme::DANGER),
                    Feed::Disconnected => (tr("未连接", "Offline"), theme::DANGER),
                    Feed::ReadOnly => (tr("只读", "Read-only"), theme::WARN),
                    Feed::Live => ("LIVE", crate::mini::FOOT_COLOR),
                };
                crate::mini::paint_footer(ui.painter(), rect, status, tone, data.wave_up.len());
            });
        if drag_pending {
            self.mini_drag_pending = true;
        }
        if back {
            self.leave_mini(&ctx);
        }
    }

    /// 收进托盘：清掉波形历史，再把工作集让给系统。
    /// 快照/规则/选中项保留，恢复窗口后不需要重新连接服务。
    pub(super) fn drop_ui_for_background(&mut self) {
        self.icon_tex = None;
        self.waves.clear();
        self.rate_order.clear();
        self.total = Wave::default();
        crate::platform::trim_working_set();
    }

    /// 火柴盒进出时切换 DWM 边框/圆角；只在状态变化时调用一次。
    pub(super) fn sync_mini_chrome(&mut self, frame: &eframe::Frame) {
        if self.mini_chrome_applied == self.mini_mode {
            return;
        }
        let Some(hwnd) = native_hwnd(frame) else {
            return;
        };
        crate::platform::set_mini_window_chrome(hwnd, self.mini_mode);
        self.placement.finish();
        self.mini_chrome_applied = self.mini_mode;
    }
}
