//! 详情卡里的「连接终端」：Matrix 配色、方向灯、tcp/udp 分段开关、逐行连接渲染。
//!
//! 从 `app/mod.rs` 拆出。`Dir` / `ConnDirs` / `ConnTab` 仍留在 mod.rs（`Sentinel` 的字段
//! 也用它），这里通过 `super::` 取用；文本截断与灯的颜色复用 `widgets`。

use super::widgets::{char_w, fit_text, lamp_color};
use super::{ConnDirs, ConnTab, Dir, LAMP_OFF};
use crate::model::Conn;
use crate::i18n::tr;
use crate::theme;
use egui::{
    pos2, vec2, Align2, Button, Color32, CornerRadius, FontId, Frame, Margin, Rect, RichText,
    Sense, Stroke, StrokeKind, Ui,
};

// 连接终端的 Matrix 配色：黑底荧光绿。三档亮度区分「数据 / 端口 / 状态」，
// 全用同一档会糊成一片，全是亮绿又刺眼。
pub(crate) const MATRIX: Color32 = theme::term::TEXT;
pub(crate) const MATRIX_DIM: Color32 = theme::term::DIM;
pub(crate) const MATRIX_BG: Color32 = theme::term::BG;
pub(crate) const MATRIX_TAB_ON: Color32 = theme::term::TAB_ON;
/// 终端行 / 方向灯的方向色：上行红、下行绿（跟 UI Demo 对齐）。
pub(crate) const TERM_UP: Color32 = theme::UP;
pub(crate) const TERM_DOWN: Color32 = theme::DOWN;

/// 详情卡里的「终端」窗体：比面板深一档的底（对齐 Demo 的 .terminal-panel，无描边，
/// 顶部的分割线由上面的 separator 给出），靠等宽字体和紧行距成像。
pub(crate) fn terminal_frame() -> Frame {
    Frame::NONE
        .fill(MATRIX_BG)
        // 对齐 Demo 的 .terminal-panel padding（上 8 / 右 12 / 下 10 / 左 12）：
        // 左下右都留边距，列表贴底但不顶死底边。
        .inner_margin(Margin {
            left: 12,
            right: 12,
            top: 8,
            bottom: 10,
        })
}

/// TCP/UDP 分段开关：会滑动的滑块 + 两个等宽标签，点哪边滑到哪边。
pub(crate) fn proto_switch(ui: &mut Ui, tab: ConnTab, tcp_n: usize, udp_n: usize, w: f32) -> Option<ConnTab> {
    let h = 24.0;
    let (rect, resp) = ui.allocate_exact_size(vec2(w, h), Sense::click());
    let half = rect.width() / 2.0;
    let p = ui.painter();

    // 外框 + 底色（对齐 Demo 的 .proto-switch）
    p.rect(
        rect,
        CornerRadius::same(4),
        theme::term::SWITCH_BG,
        Stroke::new(1.0, theme::term::SWITCH_BORDER),
        StrokeKind::Inside,
    );

    // 滑块：t=1 在左（TCP）、t=0 在右（UDP），沿用 egui 自带的缓动。
    let t = ui.ctx().animate_bool(resp.id, tab == ConnTab::Tcp);
    let tcp_x = rect.left() + 2.0;
    let udp_x = rect.left() + half;
    let thumb_x = udp_x + (tcp_x - udp_x) * t;
    let thumb = Rect::from_min_size(pos2(thumb_x, rect.top() + 2.0), vec2(half - 2.0, h - 4.0));
    p.rect(
        thumb,
        CornerRadius::same(3),
        theme::term::THUMB,
        Stroke::new(1.0, theme::OK.gamma_multiply(0.45)),
        StrokeKind::Inside,
    );

    // 两个标签 + 命中检测
    let items = [
        (ConnTab::Tcp, format!("TCP {tcp_n}")),
        (ConnTab::Udp, format!("UDP {udp_n}")),
    ];
    let hover_pos = resp.hover_pos();
    for (i, (tab_i, label)) in items.iter().enumerate() {
        let seg_rect = Rect::from_min_size(
            pos2(rect.left() + i as f32 * half, rect.top()),
            vec2(half, h),
        );
        let hovered = hover_pos.is_some_and(|hp| seg_rect.contains(hp));
        let fg = if *tab_i == tab {
            theme::term::TAB_ON_TEXT
        } else if hovered {
            theme::TEXT
        } else {
            theme::term::TAB_OFF_TEXT
        };
        let font = FontId::monospace(theme::font::LABEL);
        let g = p.layout_no_wrap(label.clone(), font.clone(), fg);
        p.galley(seg_rect.center() - vec2(g.size().x / 2.0, g.size().y / 2.0), g, fg);
    }
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    if resp.clicked() {
        if let Some(pos) = resp.interact_pointer_pos() {
            return Some(if pos.x < rect.center().x {
                ConnTab::Tcp
            } else {
                ConnTab::Udp
            });
        }
    }
    None
}

/// 终端头部的方向灯按钮：一盏小灯 + 「↑ 上行 / ↓ 下行」。点亮方向是满色、熄灭是灰；
/// 灯闪不闪看这个方向最近有没有数据。
pub(crate) fn term_dir_button(ui: &mut Ui, dir: Dir, on: bool, color: Color32, observed: Option<f32>, w: f32) -> bool {
    let blink = if on { observed.unwrap_or_default() } else { 0.0 };
    let h = 24.0;
    let (rect, resp) = ui.allocate_exact_size(vec2(w, h), Sense::click());
    let p = ui.painter();

    let (fg, bg, border) = if on {
        match dir {
            Dir::Up => (
                TERM_UP,
                TERM_UP.gamma_multiply(0.12),
                TERM_UP.gamma_multiply(0.48),
            ),
            Dir::Down => (
                TERM_DOWN,
                TERM_DOWN.gamma_multiply(0.10),
                TERM_DOWN.gamma_multiply(0.42),
            ),
        }
    } else {
        (
            theme::term::TAB_OFF_TEXT,
            theme::term::SWITCH_BG,
            theme::term::SWITCH_BORDER,
        )
    };
    p.rect(
        rect,
        CornerRadius::same(4),
        bg,
        Stroke::new(1.0, border),
        StrokeKind::Inside,
    );

    let label = rate_label(dir, observed);
    let font = FontId::monospace(theme::font::LABEL);
    let g = p.layout_no_wrap(label.to_owned(), font.clone(), fg);
    let led_r = 2.5;
    // 灯 + 4px 缝 + 文字整体居中。
    let content_w = led_r * 2.0 + 4.0 + g.size().x;
    let lc = pos2(rect.center().x - content_w / 2.0 + led_r, rect.center().y);
    // 方向开着才有灯；有没有数据决定它此刻多亮。
    let lamp = if on { lamp_color(color, blink) } else { LAMP_OFF };
    if blink > 0.02 {
        p.circle_filled(lc, led_r + 2.6 * blink, color.gamma_multiply(0.14 * blink));
        p.circle_filled(lc, led_r + 1.6 * blink, color.gamma_multiply(0.28 * blink));
    }
    p.circle_filled(lc, led_r + 1.0 * blink, lamp);
    p.galley(
        pos2(lc.x + led_r + 4.0, rect.center().y - g.size().y / 2.0),
        g,
        fg,
    );

    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp.on_hover_text(match (observed, dir) {
        (None, _) => tr("UDP 速率未观测，— 不表示零流量", "UDP rates not observed; — does not mean zero traffic"),
        (_, Dir::Up) => tr("切换显示上行", "Toggle upstream rows"),
        (_, Dir::Down) => tr("切换显示下行", "Toggle downstream rows"),
    })
    .clicked()
}

fn rate_label(dir: Dir, observed: Option<f32>) -> &'static str {
    match (dir, observed) {
        (Dir::Up, None) => tr("↑ 上行 —", "↑ Up —"),
        (Dir::Down, None) => tr("↓ 下行 —", "↓ Down —"),
        (Dir::Up, Some(_)) => tr("↑ 上行", "↑ Up"),
        (Dir::Down, Some(_)) => tr("↓ 下行", "↓ Down"),
    }
}

/// 页签按钮：选中态用暗绿底 + 荧光绿字，未选中压成灰。返回是否被点。
#[allow(dead_code)]
pub(crate) fn tab_button(ui: &mut Ui, name: &str, n: usize, active: bool, w: f32) -> bool {
    let (fg, fill) = if active {
        (MATRIX, MATRIX_TAB_ON)
    } else {
        (theme::FAINT, theme::term::TAB_OFF_BG)
    };
    ui.add(
        Button::new(
            RichText::new(format!("{name} {n}"))
                .monospace()
                .size(theme::font::LABEL)
                .color(fg),
        )
        .fill(fill)
        .min_size(vec2(w, 18.0)),
    )
    .on_hover_text(tr("点击切换 tcp / udp", "Click to switch TCP / UDP"))
    .clicked()
}

/// tcp / udp 合成一个按钮之后，点一下换一边。
#[allow(dead_code)]
pub(crate) fn next_tab(t: ConnTab) -> ConnTab {
    match t {
        ConnTab::Tcp => ConnTab::Udp,
        ConnTab::Udp => ConnTab::Tcp,
    }
}

/// 一条连接的四个字段：本地端口、对端（域名或 IP）、远端端口、状态中文标签。
/// 截断交给绘制层按像素做（对端列是弹性宽度），这里只负责把字段拆开。
pub(crate) fn conn_parts(c: &Conn) -> (String, String, String, String) {
    let port = if c.local_port == 0 {
        "*".to_string()
    } else {
        c.local_port.to_string()
    };
    let (ip, rport) = split_peer(&c.peer);
    if c.proto == "udp" && matches!(ip.as_str(), "" | "*" | "0.0.0.0" | "::")
        && matches!(rport.as_str(), "" | "*" | "0")
    {
        return (port, "—".into(), "—".into(), state_label(&c.state).into());
    }
    // 域名拿到了就显示域名：对人和 agent 来说，IP 都不是「在跟谁说话」。
    let peer = if c.domain.is_empty() { ip } else { c.domain.clone() };
    (port, peer, rport, state_label(&c.state).to_string())
}

/// `1.2.3.4:443` → (`1.2.3.4`, `443`)；`[::1]:443` → (`::1`, `443`)；没冒号整段算地址。
pub(crate) fn split_peer(peer: &str) -> (String, String) {
    if let Some(rest) = peer.strip_prefix('[') {
        if let Some(i) = rest.find("]:") {
            return (rest[..i].to_string(), rest[i + 2..].to_string());
        }
    }
    match peer.rfind(':') {
        Some(i) => (peer[..i].to_string(), peer[i + 1..].to_string()),
        None => (peer.to_string(), String::new()),
    }
}

/// 连接状态 → 中文标签。终端里中文比 3 字符缩写（EST/CLO）好读，
/// 状态列也放得下（最长的「关闭等待」四字）。
pub(crate) fn state_label(state: &str) -> &str {
    match state {
        "LISTEN" => tr("监听", "LISTEN"),
        "SYN-SENT" | "SYN-RECV" => tr("连接中", "SYN"),
        "ESTAB" => tr("已连接", "ESTAB"),
        "FIN-WAIT-1" | "FIN-WAIT-2" | "CLOSE-WAIT" => tr("关闭等待", "CLOSE-WAIT"),
        "TIME-WAIT" => tr("等待", "TIME-WAIT"),
        "CLOSING" | "LAST-ACK" => tr("关闭中", "CLOSING"),
        "CLOSED" | "DELETE-TCB" => tr("已关闭", "CLOSED"),
        "UNCONN" => tr("未连接", "UNCONN"),
        other => other,
    }
}

type Endpoint = (String, String, u16, String);

#[derive(Clone, Default)]
struct TerminalOrder {
    endpoints: Vec<Endpoint>, // 上次原始枚举顺序；不把状态、域名、速率当身份
    rows: Vec<usize>,        // 显示顺序 → 当前枚举下标
}

impl TerminalOrder {
    fn indices(&mut self, conns: &[Conn]) -> &[usize] {
        use std::collections::{HashMap, VecDeque};
        let key = |c: &Conn| (c.proto.clone(), c.local_addr.clone(), c.local_port, c.peer.clone());
        if self.endpoints.len() == conns.len() && self.endpoints.iter().zip(conns).all(|(k, c)|
            k.0 == c.proto && k.1 == c.local_addr && k.2 == c.local_port && k.3 == c.peer
        ) {
            return &self.rows;
        }
        let next: Vec<_> = conns.iter().map(key).collect();
        let mut positions = HashMap::<&Endpoint, VecDeque<usize>>::new();
        for (i, k) in next.iter().enumerate() {
            positions.entry(k).or_default().push_back(i);
        }
        let mut used = vec![false; next.len()];
        let mut rows = Vec::with_capacity(next.len());
        for &old in &self.rows {
            if let Some(i) = positions.get_mut(&self.endpoints[old]).and_then(VecDeque::pop_front) {
                rows.push(i);
                used[i] = true;
            }
        }
        rows.extend((0..next.len()).filter(|&i| !used[i]));
        self.endpoints = next;
        self.rows = rows;
        &self.rows
    }
}

#[derive(Default)]
pub(super) struct TerminalHistory {
    apps: std::collections::HashMap<String, TerminalOrder>,
}

impl TerminalHistory {
    /// 每条收到的快照都是一次观测；同帧内的断开、重连也不能合并。
    pub(super) fn observe(&mut self, snap: &crate::model::Snapshot) {
        let mut previous = std::mem::take(&mut self.apps);
        for app in &snap.apps {
            let mut order = previous.remove(&app.key).unwrap_or_default();
            order.indices(&app.conn_list);
            self.apps.insert(app.key.clone(), order);
        }
    }

    pub(super) fn rows<'a>(&self, app: &'a crate::model::AppNet, demo: bool) -> (Vec<&'a Conn>, Vec<&'a Conn>) {
        if app.blocked { return Default::default(); }
        if !demo {
            if let Some(order) = self.apps.get(&app.key) {
                return order.rows.iter().map(|&i| &app.conn_list[i]).partition(|c| c.proto == "tcp");
            }
        }
        app.conn_list.iter().partition(|c| c.proto == "tcp")
    }
}

/// 方向开关只影响活动着色，不影响行顺序。
pub(crate) fn conn_metric(c: &Conn, dirs: ConnDirs) -> f64 {
    if dirs.up && dirs.down {
        c.up_bps + c.down_bps
    } else if dirs.up {
        c.up_bps
    } else {
        c.down_bps
    }
}

/// 包数的短格式：1234 → `1.2k`，免得顶栏被一串数字撑开。
#[allow(dead_code)]
pub(crate) fn compact_num(n: u64) -> String {
    if n < 1000 {
        n.to_string()
    } else if n < 1_000_000 {
        format!("{:.1}k", n as f64 / 1000.0)
    } else {
        format!("{:.1}M", n as f64 / 1_000_000.0)
    }
}

/// 连接行行高：Demo 的 .term-body 是 10px/1.8 行高（≈18px），跟它对齐。
pub(crate) const CONN_ROW_H: f32 = 18.0;

// 连接行的列布局。本地端口列定宽，右三列（状态→远端端口→对端）锚定右缘，
// 对端列吃剩余宽度。绘制与测试共用同一组数。
/// 本地端口列宽：放得下 5 位端口 + 右对齐的箭头。
pub(crate) const PA_W: f32 = 54.0;
/// 远端端口列宽。
pub(crate) const RPORT_W: f32 = 46.0;
/// 状态列宽：放得下「关闭等待」四字。
pub(crate) const STATE_W: f32 = 70.0;
/// 列间距。
pub(crate) const TERM_GAP: f32 = 4.0;

/// 画一行连接：`端口 -> 对端 -> 远端端口  状态`。分栏对齐 Demo 的 term-row。
///
/// 行色跟这条连接自己的方向走：上行多就是红、下行多就是绿、都没动就是灰。
/// 一行行的颜色即读得出「谁在上传、谁在下载」，不再靠行尾的速率数字。
pub(crate) fn conn_row(ui: &mut Ui, c: &Conn, dirs: ConnDirs) {
    let total = ui.available_width();
    // 右三列锚定右缘：状态（70）→ 远端端口（46）→ 对端（弹性），最左是本地端口（54）。
    let state_x = total - STATE_W;
    let rport_x = state_x - TERM_GAP - RPORT_W;
    let peer_x = PA_W + TERM_GAP;
    let peer_w = (rport_x - TERM_GAP - peer_x).max(0.0);

    let (rect, _) = ui.allocate_exact_size(vec2(total, CONN_ROW_H), Sense::hover());
    let p = ui.painter();
    let cy = rect.center().y;
    let x = rect.left();

    let (port, peer, rport, state) = conn_parts(c);
    // 行色跟着这条连接自己的上下行走向：都没动就退回中性灰。
    let main = if conn_metric(c, dirs) < 1.0 {
        theme::DIM
    } else if dirs.up && (!dirs.down || c.up_bps > c.down_bps) {
        TERM_UP
    } else {
        TERM_DOWN
    };

    let mono = FontId::monospace(theme::font::TINY);
    // 箭头两个 ASCII 字符的宽，对端截断时要给它让位。
    let arrow_w = 2.0 * char_w('-', 10.0);
    p.text(pos2(x, cy), Align2::LEFT_CENTER, port, mono.clone(), main);
    p.text(
        pos2(x + PA_W, cy),
        Align2::RIGHT_CENTER,
        "->",
        mono.clone(),
        theme::FAINT,
    );
    p.text(
        pos2(x + peer_x, cy),
        Align2::LEFT_CENTER,
        fit_text(&peer, (peer_w - arrow_w).max(0.0), 10.5),
        mono.clone(),
        main,
    );
    p.text(
        pos2(x + rport_x - TERM_GAP, cy),
        Align2::RIGHT_CENTER,
        "->",
        mono.clone(),
        theme::FAINT,
    );
    p.text(pos2(x + rport_x, cy), Align2::LEFT_CENTER, rport, mono.clone(), main);
    p.text(pos2(x + state_x, cy), Align2::LEFT_CENTER, state, mono, MATRIX_DIM);
}

pub(crate) fn kv_sep(ui: &mut Ui) {
    ui.add_space(7.0);
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
    ui.painter().rect_filled(rect, 0.0, theme::SEP);
    ui.add_space(7.0);
}

pub(crate) fn kv(ui: &mut Ui, key: &str, value: &str) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 10.0;
        // 标签列固定 78px、值左对齐（Demo 的 .kv grid：78px 1fr）
        let (lrect, _) = ui.allocate_exact_size(vec2(78.0, 16.0), Sense::hover());
        ui.painter().text(
            lrect.left_center(),
            Align2::LEFT_CENTER,
            key,
            FontId::proportional(theme::font::SMALL),
            theme::FAINT,
        );
        // 长路径必须截断，完整值放悬停提示里。
        ui.add(egui::Label::new(RichText::new(value).size(theme::font::SMALL).color(theme::DIM)).truncate())
            .on_hover_text(value);
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::{ConnDirs, ConnTab, Dir};
    use super::super::widgets::{char_w, fit_text};
    use crate::model::Conn;

    /// 连接行的列不许互相压盖：这是「详情卡错位」的直接判据。
    /// 本地端口列定宽，右三列锚定右缘，对端列吃剩余宽度。
    #[test]
    #[allow(clippy::assertions_on_constants)]
    fn conn_row_columns_do_not_overlap() {
        // 模拟终端最窄的情形：详情卡内容宽度只有 260px。
        let total = 260.0_f32;
        let state_x = total - STATE_W;
        let rport_x = state_x - TERM_GAP - RPORT_W;
        let peer_x = PA_W + TERM_GAP;
        let peer_w = rport_x - TERM_GAP - peer_x;
        // 对端列仍有正宽度可用
        assert!(peer_w > 40.0, "对端列太窄 {peer_w}");

        // 再长的对端（含 IPv6 与域名两种极端），截断后也必须落进对端列宽
        let arrow_w = 2.0 * char_w('-', 10.5);
        for peer in [
            "218.11.15.33",
            "2409:8c00:8401:abcd:ffff::1",
            "slardar-bd.feishu.cn.queniukw.com",
        ] {
            let out = fit_text(peer, peer_w - arrow_w, 10.5);
            let w: f32 = out.chars().map(|c| char_w(c, 10.5)).sum();
            assert!(w <= peer_w - arrow_w, "{peer} 截断成 {out} 后仍超宽 {w}");
        }

        // 最长的状态（关闭等待 = 4 字）也必须收进状态列
        let w: f32 = state_label("CLOSE-WAIT")
            .chars()
            .map(|c| char_w(c, 10.5))
            .sum();
        assert!(w <= STATE_W, "状态「关闭等待」超宽 {w} > {STATE_W}");
    }

    #[test]
    fn conn_parts_split_fields() {
        let a = Conn {
            local_port: 80,
            peer: "1.2.3.4:443".into(),
            state: "ESTAB".into(),
            ..Default::default()
        };
        let b = Conn {
            local_port: 45678,
            peer: "2408:8207:1234:5678:abcd:ef01:2345:6789:443".into(),
            state: "CLOSE-WAIT".into(),
            ..Default::default()
        };
        let (pa, peer_a, rpa, sa) = conn_parts(&a);
        let (pb, peer_b, rpb, sb) = conn_parts(&b);
        assert_eq!(pa, "80");
        assert_eq!(pb, "45678");
        // 对端 IP 与远端端口拆开：IPv4 / IPv6 都按最后一个冒号切
        assert_eq!(peer_a, "1.2.3.4");
        assert_eq!(rpa, "443");
        assert_eq!(peer_b, "2408:8207:1234:5678:abcd:ef01:2345:6789");
        assert_eq!(rpb, "443");
        // 状态转中文标签
        assert_eq!(sa, "已连接");
        assert_eq!(sb, "关闭等待");
    }

    #[test]
    fn split_peer_handles_ipv4_ipv6_and_brackets() {
        assert_eq!(split_peer("1.2.3.4:443"), ("1.2.3.4".into(), "443".into()));
        assert_eq!(split_peer("[::1]:443"), ("::1".into(), "443".into()));
        assert_eq!(
            split_peer("2409:8c00::1:443"),
            ("2409:8c00::1".into(), "443".into())
        );
        assert_eq!(split_peer("0.0.0.0:*"), ("0.0.0.0".into(), "*".into()));
        assert_eq!(split_peer("no-port"), ("no-port".into(), "".into()));
    }

    #[test]
    fn terminal_keeps_survivors_and_appends_new_or_reopened_endpoints() {
        let conn = |proto: &str, port| Conn {
            proto: proto.into(), local_addr: "::1".into(), local_port: port,
            ..Default::default()
        };
        let a = conn("tcp", 1);
        let b = conn("tcp", 2);
        let u = conn("udp", 1);
        let mut updated = a.clone();
        updated.up_bps = 999.0;
        updated.state = "CLOSE-WAIT".into();
        updated.domain = "new.example".into();
        let mut other_addr = a.clone();
        other_addr.local_addr = "127.0.0.1".into();
        let mut order = TerminalOrder::default();
        assert_eq!(order.indices(&[a.clone(), u.clone(), b.clone()]), &[0, 1, 2]);
        assert_eq!(order.indices(&[other_addr.clone(), b.clone(), updated, u.clone()]), &[2, 3, 1, 0]);
        assert_eq!(order.indices(&[other_addr.clone(), b.clone()]), &[1, 0]);
        assert_eq!(order.indices(&[u, a, b, other_addr]), &[2, 3, 0, 1]);
    }

    /// 有域名就对端列显示域名，没有才显示 IP；远端端口始终从 peer 拆出来。
    #[test]
    fn conn_row_prefers_domain_over_ip() {
        let mut c = Conn {
            proto: "tcp".into(),
            local_port: 51000,
            peer: "20.205.243.168:443".into(),
            state: "ESTAB".into(),
            domain: "api.github.com".into(),
            ..Default::default()
        };
        let (port, peer, rport, state) = conn_parts(&c);
        assert_eq!(port, "51000");
        assert_eq!(peer, "api.github.com", "有域名就不该再显示 IP");
        assert_eq!(rport, "443", "远端端口照常从 peer 拆出");
        assert_eq!(state, "已连接");

        // 没有域名就退回 IP
        c.domain.clear();
        let (_, peer, _, _) = conn_parts(&c);
        assert_eq!(peer, "20.205.243.168");
    }

    /// 方向开关仅选择用于行色的速率。
    #[test]
    fn conn_dirs_select_activity_for_row_color() {
        let mk = |port: u16, up: f64, down: f64| Conn {
            proto: "tcp".into(),
            local_port: port,
            peer: "1.2.3.4:443".into(),
            state: "ESTAB".into(),
            up_bps: up,
            down_bps: down,
            ..Default::default()
        };
        // a 上传猛、下载少；b 反过来；c 两个都平平
        let a = mk(1000, 900.0, 10.0);
        let b = mk(2000, 10.0, 900.0);
        let c = mk(3000, 400.0, 400.0);

        let up_only = ConnDirs { up: true, down: false };
        assert_eq!(conn_metric(&a, up_only), 900.0);

        let down_only = ConnDirs { up: false, down: true };
        assert_eq!(conn_metric(&b, down_only), 900.0);
        assert_eq!(conn_metric(&c, ConnDirs::default()), 800.0);

        // 默认两盏都亮
        assert!(ConnDirs::default().up && ConnDirs::default().down, "默认上行下行都亮");
    }

    /// 至少保留一个方向：把最后一边也关掉要被拒绝。
    #[test]
    fn conn_dirs_keep_at_least_one() {
        let both = ConnDirs::default();
        assert_eq!(
            both.toggle(Dir::Up),
            Some(ConnDirs { up: false, down: true })
        );
        assert_eq!(
            both.toggle(Dir::Down),
            Some(ConnDirs { up: true, down: false })
        );
        let up_only = ConnDirs { up: true, down: false };
        assert_eq!(up_only.toggle(Dir::Up), None, "最后一边不能关");
    }

    /// 连接区默认看 tcp；合并成一个按钮之后，点一下换一边。
    #[test]
    fn conn_tab_defaults_to_tcp_and_toggles() {
        assert_eq!(ConnTab::default(), ConnTab::Tcp);
        assert_eq!(next_tab(ConnTab::Tcp), ConnTab::Udp);
        assert_eq!(next_tab(ConnTab::Udp), ConnTab::Tcp);
        assert_eq!(
            next_tab(next_tab(ConnTab::Tcp)),
            ConnTab::Tcp,
            "两下要回到原处"
        );
    }

    #[test]
    fn udp_unknown_fields_are_dashes_but_demo_peer_is_preserved() {
        let mut c = Conn {
            proto: "udp".into(), local_port: 5353, state: "UNCONN".into(),
            ..Default::default()
        };
        for raw in ["", "0.0.0.0:*", ":::*", "[::]:*"] {
            c.peer = raw.into();
            assert_eq!(conn_parts(&c), ("5353".into(), "—".into(), "—".into(), "未连接".into()));
        }
        c.peer = "224.0.0.251:5353".into();
        assert_eq!(conn_parts(&c).1, "224.0.0.251");
        assert_eq!(conn_parts(&c).2, "5353");
    }

    #[test]
    fn udp_rate_hint_marks_missing_measurements_not_idle_traffic() {
        assert_eq!(rate_label(Dir::Up, None), "↑ 上行 —");
        assert_eq!(rate_label(Dir::Down, None), "↓ 下行 —");
        assert_eq!(rate_label(Dir::Up, Some(0.0)), "↑ 上行");
    }

    /// 顶栏包数短格式
    #[test]
    fn compact_num_formats() {
        assert_eq!(compact_num(0), "0");
        assert_eq!(compact_num(999), "999");
        assert_eq!(compact_num(1234), "1.2k");
        assert_eq!(compact_num(1_500_000), "1.5M");
    }
}
