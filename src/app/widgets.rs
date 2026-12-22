//! 界面绘制原语：表头/单元格/文本截断、波形图、徽标、动作按钮、窗口按钮、灯、开关等。
//!
//! 从 `app/mod.rs` 拆出。这里全是「画什么 / 怎么画」的无状态函数，不碰 `Sentinel` 的私有
//! 字段：只收 `&Ui` / `&egui::Painter` / 模型引用，把结果（点击、宽度、颜色…）返回给上层。

use super::{Cols, SortBy, BLINK_MS, LAMP_OFF, WAVE_LEN};
use crate::i18n::{common, kind, sentinel, table, tr};
use crate::model::AppKind;
use crate::theme;
use egui::{
    pos2, vec2, Align2, Button, Color32, CornerRadius, FontId, Frame, Margin, Pos2, Rect,
    RichText, Sense, Stroke, StrokeKind, Ui,
};

/// 一个字符在给定字号下的大致宽度。
///
/// ASCII 按 0.62×size 估（现行字体实测口径），其余（中文、CJK 标点、全角符号）
/// 按 1.0×size —— 按拉丁宽度数中文会让定宽列整列失守：`微信开发者工具` 这种
/// 名字用拉丁口径截到 20 字，实际画出来宽 240px，而列只有 154px，直接压到「厂商」上。
pub(crate) fn char_w(c: char, size: f32) -> f32 {
    if c.is_ascii() {
        size * 0.62
    } else {
        size
    }
}

/// 把文本截到 w 像素以内，超出部分用 ASCII `..` 收尾。
///
/// 不能用 `…`：它在 CJK 字体里是全角，宽度约翻倍，会把右边的状态列顶歪
/// （连接列表那一列早就是这个结论，这里统一口径）。
pub(crate) fn fit_text(s: &str, w: f32, size: f32) -> String {
    if s.chars().map(|c| char_w(c, size)).sum::<f32>() <= w {
        return s.to_string();
    }
    // 先给 ".." 留出位置，再往里塞字符，保证结果严格不超过 w。
    let budget = (w - 2.0 * char_w('.', size)).max(0.0);
    let mut used = 0.0;
    let mut out = String::new();
    for c in s.chars() {
        let cw = char_w(c, size);
        if used + cw > budget {
            break;
        }
        used += cw;
        out.push(c);
    }
    out.push_str("..");
    out
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn cell_text(ui: &Ui, x: f32, y: f32, w: f32, text: &str, color: Color32, right: bool, size: f32) {
    let (pos, align) = if right {
        (pos2(x + w, y), Align2::RIGHT_CENTER)
    } else {
        (pos2(x, y), Align2::LEFT_CENTER)
    };
    // 手动截断：egui 的 painter.text 不做省略号，长文本会捅到下一列去。
    let shown = fit_text(text, w, size);
    ui.painter()
        .text(pos, align, shown, FontId::proportional(size), color);
}

pub(crate) fn cell_num(ui: &Ui, x: f32, y: f32, w: f32, text: &str, color: Color32) {
    // 右对齐贴住列右边界，数值变长只往左长，永远不会挤到前一列里去。
    ui.painter().text(
        pos2(x + w, y),
        Align2::RIGHT_CENTER,
        text,
        FontId::monospace(10.5),
        color,
    );
}

/// 画表头，返回被点中的排序列（没点返回 None）。
///
/// 只有「应用」和「带宽」两列可点：前者按名字排，后者按当前带宽排；
/// 再点一次回到默认的累计流量顺序。
pub(crate) fn header_row(ui: &mut Ui, cols: Cols, sort: SortBy) -> Option<SortBy> {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 31.0), Sense::hover());
    ui.painter().rect_filled(rect, 0.0, Color32::from_rgb(0x33, 0x37, 0x33));
    let y = rect.center().y;
    let base = rect.left();
    let mut clicked = None;

    for (x, w, label, right, col) in [
        (cols.name_x, cols.name_w, tr(table::HEADER_PROCESS, "Process / service"), false, Some(SortBy::Name)),
        (cols.vendor_x, cols.vendor_w, tr(table::HEADER_VENDOR, "Publisher"), false, None),
        (cols.user_x, cols.user_w, tr(table::HEADER_USER, "User"), false, None),
        (cols.port_x, cols.port_w, tr(table::HEADER_PORT, "Port"), true, None),
        (cols.up_x, cols.up_w, tr(table::HEADER_UP, "Up"), true, None),
        (cols.down_x, cols.down_w, tr(table::HEADER_DOWN, "Down"), true, None),
        (cols.bw_x, cols.bw_w, tr(table::HEADER_BANDWIDTH, "Traffic"), true, Some(SortBy::Rate)),
    ] {
        let active = col.is_some() && col == Some(sort);
        let color = if active { theme::TEXT } else { theme::FAINT };
        let align = if right {
            Align2::RIGHT_CENTER
        } else {
            Align2::LEFT_CENTER
        };
        let px = if right { base + x + w - 6.0 } else { base + x };
        ui.painter()
            .text(pos2(px, y), align, label, FontId::proportional(11.0), color);

        if let Some(target) = col {
            // 可点列整段都是热区，不用瞄准文字
            let hit = Rect::from_min_size(pos2(base + x, rect.top()), vec2(w, rect.height()));
            let resp = ui.interact(hit, ui.id().with(("head", label)), Sense::click());
            if resp.hovered() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            }
            resp.widget_info(|| {
                egui::WidgetInfo::labeled(
                    egui::WidgetType::Button,
                    true,
                    format!("{label} · {}", tr(table::SORT_BY, "Click to sort")),
                )
            });
            if resp.clicked() {
                // 点已经在用的那一列 = 退回默认顺序
                clicked = Some(if active { SortBy::Flow } else { target });
            }
            if active {
                // 排序标记紧挨着列名：左对齐列放文字右边，右对齐列放文字左边。
                let mx = if right { px - 24.0 } else { px + 24.0 };
                sort_mark(ui.painter(), mx, y, target == SortBy::Name, theme::TEXT);
            }
        }
    }
    ui.painter().text(
        pos2(base + cols.wave_x, y),
        Align2::LEFT_CENTER,
        tr(table::WAVE_HINT, "Traffic in the last minute"),
        FontId::proportional(11.0),
        theme::FAINT,
    );
    clicked
}

/// 表头上的小三角：指示这一列正在排序，以及升/降。
pub(crate) fn sort_mark(p: &egui::Painter, x: f32, y: f32, ascending: bool, color: Color32) {
    let s = 3.0;
    let pts = if ascending {
        vec![pos2(x, y + s), pos2(x + s, y - s), pos2(x + 2.0 * s, y + s)]
    } else {
        vec![pos2(x, y - s), pos2(x + s, y + s), pos2(x + 2.0 * s, y - s)]
    };
    p.add(egui::Shape::convex_polygon(pts, color, Stroke::NONE));
}

#[allow(clippy::too_many_arguments)]
/// 类型徽标的 (标签, 文字色, 底/边基准色)。对齐 Demo 的 .kind-app/.kind-svc/.kind-sys。
pub(crate) fn kind_style(kind: AppKind) -> (&'static str, Color32, Color32) {
    match kind {
        AppKind::App => (
            tr(kind::APP, "App"),
            Color32::from_rgb(0xb8, 0xd8, 0xae),
            Color32::from_rgb(0x8f, 0xc9, 0x9b),
        ),
        AppKind::Service => (
            tr(kind::SERVICE, "Service"),
            Color32::from_rgb(0xe0, 0xc2, 0x7c),
            Color32::from_rgb(0xe0, 0xa9, 0x4a),
        ),
        AppKind::System => (
            tr(kind::SYSTEM, "System"),
            Color32::from_rgb(0xb6, 0xc6, 0xde),
            Color32::from_rgb(0x91, 0xb6, 0xe2),
        ),
    }
}

/// 表格行里的紧凑类型徽标。返回它占用的宽度（含徽标本身）。
pub(crate) fn kind_badge(ui: &Ui, kind: AppKind, x: f32, y: f32) -> f32 {
    let (label, fg, base) = kind_style(kind);
    let font = FontId::proportional(10.5);
    let tw = ui
        .painter()
        .layout_no_wrap(label.to_owned(), font.clone(), fg)
        .size()
        .x;
    let w = tw + 10.0; // padding 0 5px
    let h = 15.0;
    let rect = Rect::from_min_size(pos2(x, y - h * 0.5), vec2(w, h));
    let p = ui.painter();
    p.rect_filled(rect, CornerRadius::same(3), base.gamma_multiply(0.12));
    p.rect_stroke(
        rect,
        CornerRadius::same(3),
        Stroke::new(1.0, base.gamma_multiply(0.25)),
        StrokeKind::Inside,
    );
    p.text(rect.center(), Align2::CENTER_CENTER, label, font, fg);
    w
}

/// 名字列里的应用图标：16×16 逻辑像素，与 Windows 任务管理器进程列表同尺寸。
/// 纹理是系统「小图标」（16 逻辑像素 × 当前 DPI），150% 下 24 物理像素画进 24 物理像素，
/// 1:1 不缩放；起点吸附到物理像素网格，避免小数偏移被双线性滤波糊掉。
/// 没有真实进程图标就空着（不强加占位图标）。
pub(crate) fn app_icon(ui: &Ui, tex: Option<&egui::TextureHandle>, x: f32, y: f32) -> f32 {
    const SIZE: f32 = 16.0;
    let ppp = ui.ctx().pixels_per_point();
    let snap = |v: f32| (v * ppp).round() / ppp;
    let r = Rect::from_min_size(pos2(snap(x), snap(y - SIZE * 0.5)), vec2(SIZE, SIZE));
    if let Some(t) = tex {
        ui.painter().image(
            t.id(),
            r,
            Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
            Color32::WHITE,
        );
    }
    SIZE
}

pub(crate) fn sparkline(ui: &Ui, rect: Rect, up: &[f64], down: &[f64], blocked: bool) {
    let painter = ui.painter();
    // Demo 的 .wave：单条折线，正常蓝 #7fa8d9，被拦截红 #c98787。
    let color = if blocked {
        Color32::from_rgb(0xc9, 0x87, 0x87)
    } else {
        Color32::from_rgb(0x7f, 0xa8, 0xd9)
    };
    let max = up
        .iter()
        .chain(down.iter())
        .fold(1024.0_f64, |a, b| a.max(*b));
    let step = rect.width() / (WAVE_LEN - 1) as f32;
    let n = up.len();
    if n < 2 {
        return;
    }
    // 右对齐：最新采样永远贴着右边，数据不够时左边留白，波形不会横向伸缩。
    let x0 = rect.right() - (n - 1) as f32 * step;
    let mut prev: Option<Pos2> = None;
    for i in 0..n {
        let v = up[i] + down[i];
        let h = ((v / max).clamp(0.0, 1.0) as f32) * rect.height();
        let p = pos2(x0 + i as f32 * step, rect.bottom() - h);
        if let Some(q) = prev {
            painter.line_segment([q, p], Stroke::new(1.2, color));
        }
        prev = Some(p);
    }
}

/// 总览波形：两条线叠画（上行蓝、下行绿）+ 三道淡网格。
///
/// 归一化用窗口内峰值，不写绝对刻度：这是「波动记录仪」，看的是形状和相对高低；
/// 绝对数在上面一行用等宽字写着，两边各司其职。
pub(crate) fn traffic_chart(p: &egui::Painter, rect: Rect, up: &[f64], down: &[f64]) {
    // 网格：Demo 用 33×23 的十字网格（在 1000×116 的 viewBox 里），换算到实际卡片。
    let grid = Color32::from_rgb(0x25, 0x2b, 0x25);
    let cell_w = rect.width() / 30.0;
    let cell_h = rect.height() / 5.0;
    let mut gx = rect.left();
    while gx <= rect.right() {
        p.line_segment(
            [pos2(gx, rect.top()), pos2(gx, rect.bottom())],
            Stroke::new(1.0, grid),
        );
        gx += cell_w;
    }
    let mut gy = rect.top();
    while gy <= rect.bottom() {
        p.line_segment(
            [pos2(rect.left(), gy), pos2(rect.right(), gy)],
            Stroke::new(1.0, grid),
        );
        gy += cell_h;
    }

    let max = up
        .iter()
        .chain(down.iter())
        .fold(1024.0_f64, |a, b| a.max(*b));
    let step = rect.width() / (WAVE_LEN - 1) as f32;

    // 波形只占下部约 62%：顶部留给「全机流量 · 近 1 分钟」和 ↑/↓ 速率文字，
    // 别让波形顶到容器顶部盖住文字（Demo 里波形 y 在 40..102，顶部是空的）。
    let wave_h = rect.height() * 0.62;

    // Demo 的 polyline：上行 #8fb3dd 宽 1.4，下行 #9bc9a9 宽 1.2。
    for (vals, color, width) in [
        (up, Color32::from_rgb(0x8f, 0xb3, 0xdd), 1.4_f32),
        (down, Color32::from_rgb(0x9b, 0xc9, 0xa9), 1.2_f32),
    ] {
        let n = vals.len();
        if n < 2 {
            continue;
        }
        let x0 = rect.right() - (n - 1) as f32 * step;
        let mut prev: Option<Pos2> = None;
        for (i, v) in vals.iter().enumerate() {
            let h = ((v / max).clamp(0.0, 1.0) as f32) * wave_h;
            let pt = pos2(x0 + i as f32 * step, rect.bottom() - h);
            if let Some(q) = prev {
                p.line_segment([q, pt], Stroke::new(width, color));
            }
            prev = Some(pt);
        }
    }
}

/// 「关闭进程」的二次确认状态机。
/// 杀进程不可逆，第一次点只上膛，3 秒内再点才开火；超时就自动卸下。
#[derive(Debug, PartialEq)]
pub(crate) enum KillStep {
    /// 上膛：记录到期时刻
    Arm(std::time::Instant),
    /// 开火
    Fire,
}

pub(crate) fn kill_step(
    armed: Option<&(String, std::time::Instant)>,
    key: &str,
    now: std::time::Instant,
) -> KillStep {
    match armed {
        Some((k, until)) if k == key && *until > now => KillStep::Fire,
        _ => KillStep::Arm(now + std::time::Duration::from_secs(3)),
    }
}

/// 详情卡里的动作图标。
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum ActionIcon {
    /// 禁止符：圈 + 斜杠。表达「切断」。
    Ban,
    /// 圈 + 勾：表达「恢复 / 解除」。
    Check,
    /// 电源符：上方留缺口的圆弧 + 一根竖线。表达「关掉」。
    Power,
}

/// 圆弧上均匀取点（egui 没有现成的 arc，`Shape::line` 拼折线即可）。
pub(crate) fn arc_points(center: Pos2, radius: f32, start_deg: f32, end_deg: f32, steps: usize) -> Vec<Pos2> {
    (0..=steps)
        .map(|i| {
            let t = i as f32 / steps as f32;
            let a = (start_deg + (end_deg - start_deg) * t).to_radians();
            pos2(center.x + radius * a.cos(), center.y + radius * a.sin())
        })
        .collect()
}

/// 行内状态徽标的类型：上行限速 / 后台长连接 / 四类传感器。
/// 全部按 Demo 的 stroke 型 SVG（24×24 viewBox）逐笔描出来，不再用「↑ / 链 / 麦摄位加」文字。
#[derive(Clone, Copy)]
pub(crate) enum RowGlyph {
    Upload,
    Link,
    Mic,
    Camera,
    Location,
    Accel,
}

/// 在 `rect` 里画一枚行内状态图标。坐标按 Demo 的 24×24 viewBox 等比缩放。
pub(crate) fn paint_row_glyph(p: &egui::Painter, rect: Rect, glyph: RowGlyph, color: Color32) {
    let m = |x: f32, y: f32| {
        pos2(
            rect.left() + x / 24.0 * rect.width(),
            rect.top() + y / 24.0 * rect.height(),
        )
    };
    let stroke = Stroke::new(1.5, color);
    match glyph {
        RowGlyph::Upload => {
            // ↑：竖线 + 箭头两撇 + 底部横线（Demo 的 UP_SVG）
            p.line_segment([m(12.0, 19.0), m(12.0, 5.0)], stroke);
            p.add(egui::Shape::line(vec![m(6.5, 10.5), m(12.0, 5.0), m(17.5, 10.5)], stroke));
            p.line_segment([m(6.0, 21.0), m(18.0, 21.0)], Stroke::new(1.0, color.gamma_multiply(0.55)));
        }
        RowGlyph::Link => {
            // 长连接：两个水平互扣的链环（一眼能认出是「链接」）
            let r = rect.width() * 4.5 / 24.0;
            p.circle_stroke(m(9.5, 12.0), r, stroke);
            p.circle_stroke(m(14.5, 12.0), r, stroke);
        }
        RowGlyph::Mic => {
            // 麦克风：胶囊 + 上弧 + 柄 + 底座
            p.rect_stroke(
                Rect::from_min_max(m(9.0, 3.0), m(15.0, 15.0)),
                CornerRadius::same(2),
                stroke,
                StrokeKind::Inside,
            );
            let center = m(12.0, 11.0);
            let radius = rect.width() * 7.0 / 24.0;
            p.add(egui::Shape::line(arc_points(center, radius, 0.0, 180.0, 20), stroke));
            p.line_segment([m(12.0, 18.0), m(12.0, 21.0)], stroke);
            p.line_segment([m(8.0, 21.0), m(16.0, 21.0)], stroke);
        }
        RowGlyph::Camera => {
            // 摄像头：机身 + 右侧取景器折角
            p.rect_stroke(
                Rect::from_min_max(m(3.0, 6.0), m(16.0, 18.0)),
                CornerRadius::same(1),
                stroke,
                StrokeKind::Inside,
            );
            p.add(egui::Shape::line(
                vec![m(16.0, 10.0), m(21.0, 7.0), m(21.0, 17.0), m(16.0, 14.0)],
                stroke,
            ));
        }
        RowGlyph::Location => {
            // 定位：水滴（圆 + 两条到尖点的切线）+ 中心小圆
            let center = m(12.0, 9.0);
            let radius = rect.width() * 7.0 / 24.0;
            p.circle_stroke(center, radius, stroke);
            p.line_segment([m(12.0, 21.0), m(5.0, 9.0)], stroke);
            p.line_segment([m(12.0, 21.0), m(19.0, 9.0)], stroke);
            p.circle_stroke(center, rect.width() * 2.4 / 24.0, stroke);
        }
        RowGlyph::Accel => {
            // 加速度：坐标轴 + 折线
            p.line_segment([m(4.0, 18.0), m(4.0, 6.0)], stroke);
            p.line_segment([m(4.0, 18.0), m(20.0, 18.0)], stroke);
            p.add(egui::Shape::line(
                vec![m(7.0, 14.0), m(10.0, 10.0), m(13.0, 13.0), m(18.0, 7.0)],
                stroke,
            ));
        }
    }
}

/// 画一个动作图标。线宽 1.5、端点圆头（`Shape::line` 自带），与窗口按钮同一支笔。
pub(crate) fn paint_action_icon(p: &egui::Painter, r: Rect, icon: ActionIcon, color: Color32) {
    let c = r.center();
    let stroke = Stroke::new(1.5, color);
    match icon {
        ActionIcon::Ban => {
            p.circle_stroke(c, 6.0, stroke);
            // 斜杠穿过整圈：禁止符的惯例是斜穿，不是斜撑在里面
            let d = 6.0 * std::f32::consts::FRAC_1_SQRT_2;
            p.line_segment([pos2(c.x - d, c.y + d), pos2(c.x + d, c.y - d)], stroke);
        }
        ActionIcon::Check => {
            p.circle_stroke(c, 6.0, stroke);
            p.line_segment(
                [pos2(c.x - 2.8, c.y + 0.1), pos2(c.x - 0.7, c.y + 2.2)],
                stroke,
            );
            p.line_segment(
                [pos2(c.x - 0.7, c.y + 2.2), pos2(c.x + 3.0, c.y - 2.3)],
                stroke,
            );
        }
        ActionIcon::Power => {
            // -60° → 240°（递增，经底部绕行）：缺口留在正上方，竖线从缺口穿进去。
            // 写成 300°→240° 递减会绕过顶部，缺口跑到下面，看着像下巴而不是电源键。
            p.add(egui::Shape::line(
                arc_points(c, 6.0, -60.0, 240.0, 24),
                stroke,
            ));
            p.line_segment([pos2(c.x, c.y - 8.5), pos2(c.x, c.y - 1.5)], stroke);
        }
    }
}

/// 详情卡里的动作按钮：左侧图标 + 文字，高 30，宽度按内容自适应。
///
/// 不用 `Button` 是因为要把图标和文字当成一组固定间距排版：`Button` 的图文混排
/// 会各自加 padding，两个按钮的图标位置对不齐。
pub(crate) fn action_button(ui: &mut Ui, icon: ActionIcon, label: &str, fg: Color32, hint: &str) -> bool {
    let font = FontId::proportional(11.5);
    let tw = ui
        .painter()
        .layout_no_wrap(label.to_owned(), font.clone(), fg)
        .size()
        .x;
    const ICON: f32 = 14.0;
    const GAP: f32 = 7.0;
    // 幽灵动作：没有底板、没有边框，只有图标 + 中文。
    // 命中区仍然按整行给，鼠标/读屏不用去戳 14px 的小图标。
    let (rect, resp) = ui.allocate_exact_size(vec2(ICON + GAP + tw, 22.0), Sense::click());
    let color = if resp.hovered() {
        mix_color(fg, Color32::WHITE, 0.22)
    } else {
        fg
    };
    let p = ui.painter();
    let icon_rect = Rect::from_center_size(
        pos2(rect.left() + ICON * 0.5, rect.center().y),
        vec2(ICON, ICON),
    );
    paint_action_icon(p, icon_rect, icon, color);
    p.text(
        pos2(rect.left() + ICON + GAP, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        font,
        color,
    );
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    // 自绘按钮也要给屏幕阅读器一个名字，否则整张详情卡对辅助技术是隐形的。
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, label));
    resp.on_hover_text(hint).clicked()
}

/// 标题栏右侧的窗口按钮。手绘，不依赖字体。
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum WinBtn {
    Min,
    Max,
    Close,
}

pub(crate) fn win_button(ui: &mut Ui, kind: WinBtn) -> bool {
    let (rect, resp) = ui.allocate_exact_size(vec2(28.0, 26.0), Sense::click());
    let bg = if resp.hovered() {
        if kind == WinBtn::Close {
            Color32::from_rgb(0xc0, 0x3a, 0x3a)
        } else {
            theme::ROW_HOVER
        }
    } else {
        Color32::TRANSPARENT
    };
    let p = ui.painter();
    if bg != Color32::TRANSPARENT {
        p.rect_filled(rect, CornerRadius::same(2), bg);
    }
    let c = if resp.hovered() {
        theme::TEXT
    } else {
        theme::DIM
    };
    let stroke = Stroke::new(1.2, c);
    let r = rect.shrink(9.0);
    match kind {
        WinBtn::Min => {
            p.line_segment(
                [pos2(r.left(), r.center().y), pos2(r.right(), r.center().y)],
                stroke,
            );
        }
        WinBtn::Max => {
            p.rect_stroke(r, CornerRadius::same(0), stroke, StrokeKind::Inside);
        }
        WinBtn::Close => {
            p.line_segment([r.left_top(), r.right_bottom()], stroke);
            p.line_segment([r.right_top(), r.left_bottom()], stroke);
        }
    }
    resp.clicked()
}

/// 灯的脉冲强度：点亮那一刻是 1，之后按 LED 余电衰减，过完 BLINK_MS 归零。
///
/// 用指数衰减而不是线性：二极管断电后亮度是先快后慢掉的，
/// 线性看起来像「有人在慢慢调光」，不像灯。
pub(crate) fn blink_level(at: Option<std::time::Instant>, now: std::time::Instant) -> f32 {
    let Some(t0) = at else { return 0.0 };
    let ms = now.saturating_duration_since(t0).as_millis() as f32;
    if ms >= BLINK_MS {
        return 0.0;
    }
    (-4.0 * (ms / BLINK_MS)).exp()
}

/// 两个颜色按 t 混合（0 = 全 a，1 = 全 b）。
pub(crate) fn mix_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let f = |x: u8, y: u8| {
        (x as f32 + (y as f32 - x as f32) * t)
            .round()
            .clamp(0.0, 255.0) as u8
    };
    Color32::from_rgb(f(a.r(), b.r()), f(a.g(), b.g()), f(a.b(), b.b()))
}

/// 灯泡颜色：**不亮就是深灰**，亮起来才是方向色（浅蓝 / 浅绿）。
///
/// 亮色往白提三成五：真实的二极管点亮时中心发白，但还会留着本来的色相——
/// 提太多两盏灯就白成一片、分不出谁在闪；不提又暗得像没通电。
pub(crate) fn lamp_color(dir: Color32, blink: f32) -> Color32 {
    let lit = mix_color(dir, Color32::WHITE, 0.35);
    mix_color(LAMP_OFF, lit, blink.clamp(0.0, 1.0))
}

/// 详情卡里的小开关（Demo 的 .mini-switch）：26×14，绿轨 + 白钮。
#[allow(dead_code)]
pub(crate) fn toggle_switch(ui: &mut Ui, on: &mut bool) -> bool {
    let (rect, resp) = ui.allocate_exact_size(vec2(26.0, 14.0), Sense::click());
    let t = ui.ctx().animate_bool(resp.id, *on);
    let track = if *on {
        Color32::from_rgb(0x6d, 0xa3, 0x7a)
    } else {
        Color32::from_rgb(0x4c, 0x53, 0x4c)
    };
    let p = ui.painter();
    p.rect_filled(rect, CornerRadius::same(7), track);
    let knob_r = 5.0;
    let x = rect.left() + 7.0 + t * 12.0;
    p.circle_filled(
        pos2(x, rect.center().y),
        knob_r,
        Color32::from_rgb(0xee, 0xf2, 0xee),
    );
    resp.widget_info(|| {
        egui::WidgetInfo::selected(egui::WidgetType::Checkbox, true, *on, tr(common::SWITCH, "Toggle"))
    });
    if resp.clicked() {
        *on = !*on;
        true
    } else {
        false
    }
}

pub(crate) fn fmt_duration(secs: u64) -> String {
    if secs < 60 {
        format!("{secs} 秒")
    } else if secs < 3600 {
        format!("{} 分 {} 秒", secs / 60, secs % 60)
    } else {
        format!("{} 小时 {} 分", secs / 3600, (secs % 3600) / 60)
    }
}

/// 标题栏导航页签（Demo 的 .navtab）：28px 高，active 灰绿底 + 边框，可选红底计数胶囊。
pub(crate) fn navtab(ui: &mut Ui, label: &str, active: bool, badge: Option<&str>) -> bool {
    let font = FontId::proportional(12.0);
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_owned(), font.clone(), theme::TEXT);
    let badge_w = 18.0_f32;
    let pad = 14.0;
    let inner_gap = 6.0;
    let w = galley.size().x + if badge.is_some() { inner_gap + badge_w } else { 0.0 } + 2.0 * pad;
    let h = 28.0;
    let (rect, resp) = ui.allocate_exact_size(vec2(w, h), Sense::click());
    let p = ui.painter();
    if active {
        p.rect_filled(rect, CornerRadius::same(4), Color32::from_rgb(0x48, 0x4e, 0x48));
        p.rect_stroke(
            rect,
            CornerRadius::same(4),
            Stroke::new(1.0, Color32::from_rgb(0x5b, 0x62, 0x5b)),
            StrokeKind::Inside,
        );
    } else if resp.hovered() {
        p.rect_filled(rect, CornerRadius::same(4), Color32::from_rgb(0x41, 0x46, 0x41));
    }
    let fg = if active || resp.hovered() { theme::TEXT } else { theme::DIM };
    p.galley(
        pos2(rect.left() + pad, rect.center().y - galley.size().y / 2.0),
        galley,
        fg,
    );
    if let Some(b) = badge {
        let bx = rect.right() - pad - badge_w;
        let badge_rect = Rect::from_min_size(pos2(bx, rect.center().y - 8.0), vec2(badge_w, 16.0));
        p.rect_filled(badge_rect, CornerRadius::same(8), theme::DANGER);
        p.text(
            badge_rect.center(),
            Align2::CENTER_CENTER,
            b,
            FontId::monospace(11.0),
            Color32::from_rgb(0x1e, 0x11, 0x11),
        );
    }
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp.widget_info(|| {
        egui::WidgetInfo::selected(egui::WidgetType::SelectableLabel, true, active, label)
    });
    resp.clicked()
}

/// 标题栏的「哨兵模式」按钮（Demo 的 .sentinel-btn）：方块+圆点图标 + 文字。
pub(crate) fn sentinel_button(ui: &mut Ui) -> bool {
    let (rect, resp) = ui.allocate_exact_size(vec2(88.0, 28.0), Sense::click());
    let p = ui.painter();
    let hovered = resp.hovered();
    let (bg, border, fg) = if hovered {
        (
            Color32::from_rgb(0x37, 0x47, 0x37),
            Color32::from_rgb(0x7f, 0xa8, 0x8c),
            Color32::from_rgb(0xdd, 0xff, 0xe2),
        )
    } else {
        (
            Color32::from_rgb(0x2f, 0x3b, 0x2f),
            Color32::from_rgb(0x52, 0x64, 0x52),
            Color32::from_rgb(0xb9, 0xdf, 0xbf),
        )
    };
    p.rect_filled(rect, CornerRadius::same(4), bg);
    p.rect_stroke(rect, CornerRadius::same(4), Stroke::new(1.0, border), StrokeKind::Inside);
    // 图标：圆角方块外框 + 中心实心圆（Demo 的 SVG）
    let c = pos2(rect.left() + 11.0, rect.center().y);
    p.rect_stroke(
        Rect::from_center_size(c, vec2(12.0, 12.0)),
        CornerRadius::same(2),
        Stroke::new(1.2, fg),
        StrokeKind::Inside,
    );
    p.circle_filled(c, 2.5, fg);
    p.text(
        pos2(rect.left() + 20.0, rect.center().y),
        Align2::LEFT_CENTER,
        tr(sentinel::MODE, "Sentinel"),
        FontId::proportional(11.5),
        fg,
    );
    if hovered {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp.on_hover_text(tr(sentinel::MODE_HINT, "Enter compact mode; reopen from the tray"))
        .clicked()
}

/// 工具栏的账户筛选分段控件（Demo 的 .seg）：暗底容器里几个等宽按钮，返回被点下标。
pub(crate) fn seg_group(ui: &mut Ui, options: &[(&str, bool)]) -> Option<usize> {
    let mut clicked = None;
    Frame::NONE
        .fill(Color32::from_rgb(0x2b, 0x2e, 0x2b))
        .stroke(Stroke::new(1.0, theme::SEP))
        .corner_radius(CornerRadius::same(4))
        .inner_margin(Margin::same(2))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                for (i, (label, active)) in options.iter().enumerate() {
                    let (fg, fill) = if *active {
                        (theme::TEXT, Color32::from_rgb(0x4d, 0x53, 0x4d))
                    } else {
                        (theme::DIM, Color32::TRANSPARENT)
                    };
                    let resp = ui.add(
                        Button::new(RichText::new(*label).size(12.0).color(fg))
                            .fill(fill)
                            .corner_radius(CornerRadius::same(3))
                            .min_size(vec2(0.0, 24.0)),
                    );
                    resp.widget_info(|| {
                        egui::WidgetInfo::selected(
                            egui::WidgetType::SelectableLabel,
                            true,
                            *active,
                            *label,
                        )
                    });
                    if resp.clicked() {
                        clicked = Some(i);
                    }
                }
            });
        });
    clicked
}

/// 详情卡里的上行限速档位（Demo 的 .limit-chip）。
pub(crate) fn limit_chip(ui: &mut Ui, label: &str, active: bool) -> bool {
    let (fg, fill, border) = if active {
        (
            Color32::from_rgb(0xd9, 0xec, 0xdc),
            Color32::from_rgb(0x8f, 0xc9, 0x9b).gamma_multiply(0.16),
            Color32::from_rgb(0x7f, 0xa8, 0x8c),
        )
    } else {
        (theme::FAINT, Color32::from_rgb(0x23, 0x27, 0x23), theme::SEP)
    };
    let resp = ui.add(
        Button::new(RichText::new(label).monospace().size(10.5).color(fg))
            .fill(fill)
            .stroke(Stroke::new(1.0, border))
            .corner_radius(CornerRadius::same(4))
            .min_size(vec2(0.0, 23.0)),
    );
    resp.clicked()
}

pub(crate) fn filter_chip(ui: &mut Ui, label: &str, on: &mut bool) {
    filter_chip_hint(ui, label, on, None);
}

/// 工具栏的筛选 chip（Demo 的 .chip）：26px 高、灰底 + 细边，active 提亮 + 蓝边。
pub(crate) fn filter_chip_hint(ui: &mut Ui, label: &str, on: &mut bool, hint: Option<&str>) {
    let (fg, fill, border) = if *on {
        (theme::TEXT, Color32::from_rgb(0x4d, 0x53, 0x4d), theme::ACCENT)
    } else {
        (theme::DIM, theme::FIELD, theme::SEP)
    };
    let resp = ui.add(
        Button::new(RichText::new(label).size(12.0).color(fg))
            .fill(fill)
            .stroke(Stroke::new(1.0, border))
            .corner_radius(CornerRadius::same(4))
            .min_size(vec2(0.0, 26.0)),
    );
    // 筛选按钮也要让读屏知道「已选中」，不能只靠底色。
    resp.widget_info(|| {
        egui::WidgetInfo::selected(egui::WidgetType::SelectableLabel, true, *on, label)
    });
    let resp = match hint {
        Some(h) => resp.on_hover_text(h),
        None => resp,
    };
    if resp.clicked() {
        *on = !*on;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::{BLINK_MS, LAMP_OFF};
    use crate::theme;
    use egui::{pos2, Color32};

    /// 灯的脉冲：点亮瞬间最亮，之后指数衰减，过完 BLINK_MS 必须归零。
    /// 不归零的话灯会常亮，而且刷新率会一直挂在 60fps。
    #[test]
    fn blink_decays_like_an_led_pulse() {
        let now = std::time::Instant::now();
        assert_eq!(blink_level(None, now), 0.0, "没动过就完全不亮");
        assert_eq!(blink_level(Some(now), now), 1.0, "点亮那一刻是满亮");

        let half = now - std::time::Duration::from_millis((BLINK_MS / 2.0) as u64);
        let v = blink_level(Some(half), now);
        assert!(v > 0.1 && v < 0.35, "半程应衰减到一成多，实际 {v}");

        let done = now - std::time::Duration::from_millis(BLINK_MS as u64);
        assert_eq!(blink_level(Some(done), now), 0.0, "脉冲过完必须归零");
        // 时钟回拨（未来时刻）不能算出负值或大于 1
        let future = now + std::time::Duration::from_millis(10);
        assert!((0.0..=1.0).contains(&blink_level(Some(future), now)));
    }

    /// 灯不亮时必须是深灰（熄灭），亮起时才是方向色（浅蓝 / 浅绿）。
    #[test]
    fn lamp_is_dark_when_off_and_direction_colored_when_lit() {
        // 熄灭：两盏都一个样，不表达方向
        assert_eq!(lamp_color(theme::ACCENT, 0.0), LAMP_OFF);
        assert_eq!(lamp_color(theme::OK, 0.0), LAMP_OFF);
        assert!(LAMP_OFF.r() < 0x60, "熄灭要够暗：{LAMP_OFF:?}");

        // 亮起：上行仍偏蓝、下行仍偏绿，而且比熄灭亮得多
        let blue = lamp_color(theme::ACCENT, 1.0);
        let green = lamp_color(theme::OK, 1.0);
        assert!(
            blue.b() > blue.r() && blue.b() > blue.g(),
            "上行是浅蓝：{blue:?}"
        );
        assert!(
            green.g() > green.r() && green.g() > green.b(),
            "下行是浅绿：{green:?}"
        );
        let lum = |c: Color32| c.r() as u32 + c.g() as u32 + c.b() as u32;
        assert!(
            lum(blue) > lum(LAMP_OFF) * 2,
            "亮起要明显更亮：{blue:?} vs {LAMP_OFF:?}"
        );

        // 中间档要在「熄灭」与「亮起」之间单调过渡，不能跳
        let mid = lamp_color(theme::ACCENT, 0.5);
        assert!(mid.r() > LAMP_OFF.r() && mid.r() < blue.r(), "{mid:?}");
    }

    /// 电源符的弧：两端都在上半平面，且真的绕过底部——缺口朝上，竖线才像插进开关。
    #[test]
    fn power_arc_leaves_the_gap_on_top() {
        let pts = arc_points(pos2(0.0, 0.0), 6.0, -60.0, 240.0, 24);
        assert_eq!(pts.len(), 25);
        let first = pts.first().unwrap();
        let last = pts.last().unwrap();
        assert!(first.y < -4.0 && first.x > 2.0, "起点在右上：{first:?}");
        assert!(last.y < -4.0 && last.x < -2.0, "终点在左上：{last:?}");
        assert!(
            pts.iter().any(|p| p.y > 5.0),
            "弧必须绕过下半圈，否则缺口跑到下面去了"
        );
        // 每个点都要落在圆上（6px 半径）
        for p in &pts {
            assert!((p.x * p.x + p.y * p.y - 36.0).abs() < 0.6, "{p:?} 不在圆上");
        }
    }

    /// 列宽按「字宽」算：中文按字号宽（约 2 倍拉丁宽），截断用 ASCII `..`。
    /// 回归：旧实现按 size×0.62 数*字符*，154px 的列会放过 20 个中文字
    /// （实际画出来 240px），直接压到「厂商」列上。
    #[test]
    fn text_fits_the_column_for_cjk_and_ascii() {
        let w = 154.0; // 应用名列可用宽（固定的测试口径）
        let size = 12.0;
        let width = |s: &str| s.chars().map(|c| char_w(c, size)).sum::<f32>();

        assert_eq!(fit_text("curl", w, size), "curl", "放得下就原样返回");

        // 长中文名必须被截到列内，且以 ASCII 收尾
        let shown = fit_text("微信开发者工具后台常驻进程", w, size);
        assert!(
            width(&shown) <= w,
            "{shown:?} 占 {}px，列只有 {w}px",
            width(&shown)
        );
        assert!(shown.ends_with(".."), "必须用 ASCII 的 .. 收尾：{shown:?}");
        assert!(!shown.is_ascii(), "不该把中文整段吞掉：{shown:?}");
        assert!(shown.starts_with("微信"), "开头要留得下：{shown:?}");

        // 纯 ASCII 长串同样受约束
        let shown = fit_text("very-long-binary-name-for-a-daemon", w, size);
        assert!(width(&shown) <= w && shown.ends_with(".."), "{shown:?}");

        // 中英混排
        let shown = fit_text("腾讯会议 wemeetapp 后台常驻", w, size);
        assert!(width(&shown) <= w, "{shown:?} 占 {}px", width(&shown));
    }

    /// 关进程必须点两次：第一次只上膛，3 秒内再点才开火；换个应用或超时都要重新上膛。
    #[test]
    fn kill_needs_two_clicks_and_expires() {
        let now = std::time::Instant::now();
        // 从没点过 → 上膛
        match kill_step(None, "k1", now) {
            KillStep::Arm(until) => assert!(until > now + std::time::Duration::from_secs(2)),
            KillStep::Fire => panic!("第一次点不该开火"),
        }
        // 已上膛且未过期 → 开火
        let armed = ("k1".to_string(), now + std::time::Duration::from_secs(2));
        assert_eq!(kill_step(Some(&armed), "k1", now), KillStep::Fire);
        // 已过期 → 重新上膛
        let expired = ("k1".to_string(), now - std::time::Duration::from_millis(1));
        assert!(matches!(
            kill_step(Some(&expired), "k1", now),
            KillStep::Arm(_)
        ));
        // 上膛的是别的应用 → 不能替它开火
        assert!(matches!(
            kill_step(Some(&armed), "k2", now),
            KillStep::Arm(_)
        ));
    }
}