//! 详情卡里的「连接终端」：Matrix 配色、方向灯、tcp/udp 分段开关、逐行连接渲染。
//!
//! 从 `app/mod.rs` 拆出。`Dir` / `ConnDirs` / `ConnTab` 仍留在 mod.rs（`Sentinel` 的字段
//! 也用它），这里通过 `super::` 取用；文本截断与灯的颜色复用 `widgets`。

use super::widgets::{fit_text, lamp_color};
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

/// 终端向上回溯的最大条数：窗体只露 8 行，其余滚在历史里。
pub(super) const TERM_BACKLOG: usize = 60;

/// 终端里的一行：连接在「记下那一刻」的快照（速率按那一刻冻结），
/// `fresh` 表示它是最近一次观测刚追加的——只有新滚出来的行才有资格点亮方向灯。
#[derive(Clone)]
pub(super) struct TermLine {
    pub conn: Conn,
    pub fresh: bool,
}

/// 每个应用一份终端滚动日志。终端的语义是「向上滚动的信息流」：
/// 新出现的连接、状态变化、正在传输（≥1 B/s）各追加一行，最新在最底，最多留 60 行，
/// 更旧的挤出去。空闲且没变化的连接不重复追加，免得 500 ms 一条把回溯冲光。
#[derive(Default)]
struct AppLog {
    order: TerminalOrder,
    lines: std::collections::VecDeque<TermLine>,
    seen: std::collections::HashMap<Endpoint, String>,
}

#[derive(Default)]
pub(super) struct TerminalHistory {
    apps: std::collections::HashMap<String, AppLog>,
}

impl TerminalHistory {
    /// 每条收到的快照都是一次观测；同帧内的断开、重连也不能合并。
    pub(super) fn observe(&mut self, snap: &crate::model::Snapshot) {
        let mut previous = std::mem::take(&mut self.apps);
        for app in &snap.apps {
            let mut log = previous.remove(&app.key).unwrap_or_default();
            for l in log.lines.iter_mut() {
                l.fresh = false;
            }
            if app.blocked {
                log.seen.clear();
                log.order = TerminalOrder::default();
                self.apps.insert(app.key.clone(), log);
                continue;
            }
            let idx = log.order.indices(&app.conn_list).to_vec();
            let mut seen = std::collections::HashMap::with_capacity(idx.len());
            for &i in &idx {
                let c = &app.conn_list[i];
                let ep = (c.proto.clone(), c.local_addr.clone(), c.local_port, c.peer.clone());
                let changed = log.seen.get(&ep) != Some(&c.state);
                let moving = c.up_bps >= 1.0 || c.down_bps >= 1.0;
                if changed || moving {
                    log.lines.push_back(TermLine { conn: c.clone(), fresh: true });
                    while log.lines.len() > TERM_BACKLOG {
                        log.lines.pop_front();
                    }
                }
                seen.insert(ep, c.state.clone());
            }
            log.seen = seen;
            self.apps.insert(app.key.clone(), log);
        }
    }

    /// 当前页签要显示的行（最旧 → 最新）。真实模式读滚动日志；
    /// 演示模式直接看快照里的仿真连接（demo_push_term 每 900 ms 追加一条、封顶 8 条）。
    pub(super) fn lines(&self, app: &crate::model::AppNet, tab: ConnTab, demo: bool) -> Vec<TermLine> {
        if app.blocked {
            return Vec::new();
        }
        let want_tcp = tab == ConnTab::Tcp;
        if !demo {
            if let Some(log) = self.apps.get(&app.key) {
                return log
                    .lines
                    .iter()
                    .filter(|l| (l.conn.proto == "tcp") == want_tcp)
                    .cloned()
                    .collect();
            }
        }
        app.conn_list
            .iter()
            .filter(|c| (c.proto == "tcp") == want_tcp)
            .map(|c| TermLine { conn: c.clone(), fresh: true })
            .collect()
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
pub(crate) const PA_W: f32 = 44.0;
/// 状态列宽：放得下「关闭等待」四字。
pub(crate) const STATE_W: f32 = 66.0;
/// 方向速率块宽：两格各放 `↑88.3K` / `↓4.1K`，红=上行、绿=下行。
pub(crate) const RATES_W: f32 = 72.0;
/// 列间距。
pub(crate) const TERM_GAP: f32 = 3.0;

/// 单向速率的短标签（不带 /s）：`467B` / `4.1K` / `88K` / `1.2M`，最多 4 个字符，
/// 保证 `↑88.3K` 这种一格放得下，速率列不会把对端顶掉。
pub(crate) fn short_rate(bps: f64) -> String {
    if bps < 1000.0 {
        format!("{bps:.0}B")
    } else if bps < 1e6 {
        let v = bps / 1e3;
        if v < 10.0 {
            format!("{v:.1}K")
        } else {
            format!("{v:.0}K")
        }
    } else if bps < 1e9 {
        let v = bps / 1e6;
        if v < 10.0 {
            format!("{v:.1}M")
        } else {
            format!("{v:.0}M")
        }
    } else {
        format!("{:.1}G", bps / 1e9)
    }
}

/// 行色跟着这条连接自己的上下行走向：上行有量且不小于下行 → 红；
/// 下行有量 → 绿；都没动 → 中性灰。被关掉的方向不参与判断。
pub(crate) fn row_color(c: &Conn, dirs: ConnDirs) -> Color32 {
    let up = if dirs.up { c.up_bps } else { 0.0 };
    let down = if dirs.down { c.down_bps } else { 0.0 };
    // 阈值 0.5 B/s：速率显示取整到 1B 的量也要染上方向色，免得「有数字还是灰的」。
    if up < 0.5 && down < 0.5 {
        theme::DIM
    } else if up >= down {
        TERM_UP
    } else {
        TERM_DOWN
    }
}

/// 画一行连接：`端口 -> 对端:远端端口   ↑上行 ↓下行   状态`。
///
/// 行色跟这条连接自己的方向走：上行多就是红、下行多就是绿、都没动就是灰；
/// 右侧两格速率各自上色（上行红、下行绿），一行行读得出「谁在上传、谁在下载」。
pub(crate) fn conn_row(ui: &mut Ui, c: &Conn, dirs: ConnDirs) {
    let total = ui.available_width();
    // 右三列锚定右缘：状态 → 速率块 → 对端（弹性），最左是本地端口。
    let state_x = total - STATE_W;
    let rates_x = state_x - TERM_GAP - RATES_W;
    let peer_x = PA_W + TERM_GAP;
    let peer_w = (rates_x - TERM_GAP - peer_x).max(0.0);

    let (rect, resp) = ui.allocate_exact_size(vec2(total, CONN_ROW_H), Sense::hover());
    let p = ui.painter();
    let cy = rect.center().y;
    let x = rect.left();

    let (port, peer, rport, state) = conn_parts(c);
    let main = row_color(c, dirs);

    let mono = FontId::monospace(theme::font::TINY);
    p.text(pos2(x, cy), Align2::LEFT_CENTER, port, mono.clone(), main);
    p.text(
        pos2(x + PA_W, cy),
        Align2::RIGHT_CENTER,
        "->",
        mono.clone(),
        theme::FAINT,
    );
    // 对端与远端端口合并成一列（`221.204.188.56:443`），把省下的宽度让给上下行速率。
    let host = if rport.is_empty() || rport == "—" {
        peer
    } else {
        format!("{peer}:{rport}")
    };
    let host_full = host.clone();
    let host = fit_text(&host, peer_w, 10.0);
    p.text(
        pos2(x + peer_x, cy),
        Align2::LEFT_CENTER,
        &host,
        mono.clone(),
        main,
    );

    // 方向速率：红=上行数据、绿=下行数据；该方向没数据或灯已关就压成暗绿。
    let up_txt = format!("↑{}", short_rate(c.up_bps));
    let up_col = if dirs.up && c.up_bps >= 0.5 {
        TERM_UP
    } else {
        MATRIX_DIM
    };
    p.text(pos2(x + rates_x, cy), Align2::LEFT_CENTER, up_txt, mono.clone(), up_col);
    let dn_txt = format!("↓{}", short_rate(c.down_bps));
    let dn_col = if dirs.down && c.down_bps >= 0.5 {
        TERM_DOWN
    } else {
        MATRIX_DIM
    };
    p.text(
        pos2(x + rates_x + RATES_W * 0.5, cy),
        Align2::LEFT_CENTER,
        dn_txt,
        mono.clone(),
        dn_col,
    );
    p.text(pos2(x + state_x, cy), Align2::LEFT_CENTER, state, mono, MATRIX_DIM);
    resp.on_hover_text(format!(
        "{host_full}  ↑{} ↓{}",
        short_rate(c.up_bps),
        short_rate(c.down_bps)
    ));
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
    /// 本地端口列定宽，右三列（状态 / 速率块 / 对端）锚定右缘，对端列吃剩余宽度。
    #[test]
    #[allow(clippy::assertions_on_constants)]
    fn conn_row_columns_do_not_overlap() {
        // 终端内宽按实测取保守值（详情卡 332 - 终端左右内边距 12×2 - 边框/取整 ≈ 304）。
        let total = 304.0_f32;
        let state_x = total - STATE_W;
        let rates_x = state_x - TERM_GAP - RATES_W;
        let peer_x = PA_W + TERM_GAP;
        let peer_w = rates_x - TERM_GAP - peer_x;
        // 对端列仍有足够宽度
        assert!(peer_w > 105.0, "对端列太窄 {peer_w}");

        // 对端:端口（含 IPv4、IPv6 与域名三种极端），截断后也必须落进对端列宽
        for peer in [
            "221.204.188.56:443",
            "2409:8c00:8401:abcd:ffff::1:443",
            "slardar-bd.feishu.cn.queniukw.com:443",
        ] {
            let out = fit_text(peer, peer_w, 10.0);
            let w: f32 = out.chars().map(|c| char_w(c, 10.0)).sum();
            assert!(w <= peer_w, "{peer} 截断成 {out} 后仍超宽 {w}");
        }

        // 5 位端口 + 右对齐箭头必须收进端口列
        let w: f32 = "54269".chars().map(|c| char_w(c, 10.0)).sum::<f32>()
            + 2.0 * char_w('-', 10.0);
        assert!(w <= PA_W, "端口列放不下 5 位端口 + 箭头 {w} > {PA_W}");

        // 最长的状态（关闭等待 = 4 字）也必须收进状态列
        let w: f32 = state_label("CLOSE-WAIT")
            .chars()
            .map(|c| char_w(c, 10.0))
            .sum();
        assert!(w <= STATE_W, "状态「关闭等待」超宽 {w} > {STATE_W}");

        // 速率格：`↑8.3K` 这种最长 5 个字符（箭头全宽 + 4 ASCII）放得下一半宽度
        let w: f32 = "↑8.3K".chars().map(|c| char_w(c, 10.0)).sum();
        assert!(w <= RATES_W * 0.5, "速率格放不下 ↑8.3K: {w} > {}", RATES_W * 0.5);
    }

    /// 速率短标签：最多 4 个字符，方向箭头另算。
    #[test]
    fn short_rate_formats_compactly() {
        assert_eq!(short_rate(0.0), "0B");
        assert_eq!(short_rate(467.1), "467B");
        assert_eq!(short_rate(4_100.0), "4.1K");
        assert_eq!(short_rate(88_300.0), "88K");
        assert_eq!(short_rate(1_200_000.0), "1.2M");
        assert_eq!(short_rate(2_500_000_000.0), "2.5G");
        for v in [0.0, 999.0, 1e3, 9.9e3, 1e4, 9.99e5, 1e6, 9.9e6, 1e9, 5e9] {
            assert!(short_rate(v).len() <= 4, "{} -> {}", v, short_rate(v));
        }
    }

    /// 行色：上行有量 → 红，下行有量 → 绿，都没动 → 灰；关掉的灯不参与判断。
    #[test]
    fn row_color_red_for_upload_green_for_download() {
        let mk = |up: f64, down: f64| Conn {
            proto: "tcp".into(),
            local_port: 1000,
            peer: "1.2.3.4:443".into(),
            state: "ESTAB".into(),
            up_bps: up,
            down_bps: down,
            ..Default::default()
        };
        let both = ConnDirs::default();
        assert!(both.up && both.down, "默认上行下行都亮");
        assert_eq!(row_color(&mk(0.0, 0.0), both), theme::DIM);
        assert_eq!(row_color(&mk(0.6, 0.0), both), TERM_UP, "≥0.5 B/s 就染色");
        assert_eq!(row_color(&mk(500.0, 0.0), both), TERM_UP);
        assert_eq!(row_color(&mk(0.0, 500.0), both), TERM_DOWN);
        assert_eq!(row_color(&mk(900.0, 100.0), both), TERM_UP);
        assert_eq!(row_color(&mk(100.0, 900.0), both), TERM_DOWN);
        // 关掉下行灯后只看上行：下行再大也不染绿
        let up_only = ConnDirs { up: true, down: false };
        assert_eq!(row_color(&mk(0.0, 900.0), up_only), theme::DIM);
        assert_eq!(row_color(&mk(10.0, 900.0), up_only), TERM_UP);
        // 关掉上行灯后只看下行
        let down_only = ConnDirs { up: false, down: true };
        assert_eq!(row_color(&mk(900.0, 0.0), down_only), theme::DIM);
        assert_eq!(row_color(&mk(900.0, 10.0), down_only), TERM_DOWN);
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

    /// 终端滚动日志：新出现的连接、状态变化、正在传输（≥1 B/s）各追加一行，最新在最底，
    /// 最多留 `TERM_BACKLOG`=60 条；空闲且没变化的不重复追加，历史行冻结速率、不算 fresh。
    #[test]
    fn terminal_log_scrolls_up_and_keeps_last_60_lines() {
        use crate::model::{AppNet, Snapshot};
        let conn = |port: u16, rate: f64| Conn {
            proto: "tcp".into(),
            local_port: port,
            state: "ESTAB".into(),
            up_bps: rate,
            ..Default::default()
        };
        let app = |conns: Vec<Conn>| AppNet {
            key: "k".into(),
            name: "t".into(),
            conn_list: conns,
            ..Default::default()
        };
        let snap = |a: &AppNet| {
            let mut s = Snapshot::default();
            s.apps.push(a.clone());
            s
        };
        let mut h = TerminalHistory::default();

        // 帧 1：新连接出现 → 各记一行（含 0 流量的空闲连接）
        let a = app(vec![conn(1, 0.0), conn(2, 0.0)]);
        h.observe(&snap(&a));
        let rows = h.lines(&a, ConnTab::Tcp, false);
        assert_eq!(rows.iter().map(|l| l.conn.local_port).collect::<Vec<_>>(), [1, 2]);
        assert!(rows.iter().all(|l| l.fresh), "刚追加的行是 fresh");

        // 帧 2：没流量也没变化 → 不追加，旧行降级为历史（灯不该被旧行点亮）
        h.observe(&snap(&a));
        let rows = h.lines(&a, ConnTab::Tcp, false);
        assert_eq!(rows.len(), 2, "空闲连接不能每帧重复追加，否则 60 条回溯会被冲光");
        assert!(rows.iter().all(|l| !l.fresh));

        // 帧 3：有流量了 → 追加一行新速率，旧行仍留在上面
        let moving = app(vec![conn(1, 0.0), conn(2, 777.0)]);
        h.observe(&snap(&moving));
        let rows = h.lines(&moving, ConnTab::Tcp, false);
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[2].conn.local_port, 2);
        assert_eq!(rows[2].conn.up_bps, 777.0);
        assert!(rows[2].fresh && !rows[0].fresh);

        // 连续 70 帧有流量 → 最多留 60 条，最旧的从顶上挤出去，最新的在底
        for i in 0..70 {
            let m = app(vec![conn(2, 800.0 + i as f64)]);
            h.observe(&snap(&m));
        }
        let last = app(vec![conn(2, 869.0)]);
        let rows = h.lines(&last, ConnTab::Tcp, false);
        assert_eq!(rows.len(), TERM_BACKLOG);
        assert_eq!(rows.last().unwrap().conn.up_bps, 869.0, "最新一条在最底");

        // 状态变化也算事件：同一连接换成 CLOSE-WAIT 追加一行
        let mut closing = conn(2, 0.0);
        closing.state = "CLOSE-WAIT".into();
        let c = app(vec![closing]);
        h.observe(&snap(&c));
        let rows = h.lines(&c, ConnTab::Tcp, false);
        assert_eq!(rows.last().unwrap().conn.state, "CLOSE-WAIT");
    }

    #[test]
    fn terminal_keeps_survivors_and_appends_new_or_reopened_endpoints() {        let conn = |proto: &str, port| Conn {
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
