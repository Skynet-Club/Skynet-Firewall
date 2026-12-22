//! 火柴盒形态：同一个窗口缩到 272×132 时画的东西。
//!
//! **为什么不用第二个 viewport**（这是踩出来的三个坑）：
//! - egui + wgpu 在多 viewport 下字体图集会越界，直接 panic
//!   （`Queue::write_texture` 要写 Y 26..49，目标纹理只有 32 高）；
//! - Wayland 下独立窗口**无法置顶**（协议层没有这个能力），浮窗被任何原生窗口盖住，点不到；
//! - 独立窗口的 `Minimized(false)` 还原也不可靠，切回大窗时可能只剩一片空白。
//!
//! 改成「同一个窗口缩放」之后三个问题一起消失：窗口尺寸在 Wayland 是允许改的
//! （`xdg_toplevel` 的 resize 是标准能力，被限制的只是「定位」）。
//!
//! 这里只负责画。数据由主界面按帧算好交进来，切换动作也由主界面执行。

use crate::theme;
use egui::{pos2, vec2, Align2, Color32, FontId, Painter, Rect, Stroke, Ui};
use std::time::{Duration, Instant};

/// 火柴盒尺寸（逻辑像素）。窗口缩到的大小时刻用它。
pub const W: f32 = 272.0;
pub const H: f32 = 132.0;

/// 右上角两个图标的尺寸与间距：展开贴最右缘，图钉在它左边。
const ICON: f32 = 22.0;
const ICON_GAP: f32 = 3.0;

/// Matrix 配色：黑底、磷光绿、等宽字。
///
/// 只在这块里用，不进 theme：主界面是工程灰，这块是「终端里的眼睛」，
/// 两套色板混在一起会互相削味道。
mod mx {
    use egui::Color32;
    pub const BG: Color32 = Color32::from_rgb(0x00, 0x00, 0x00);
    pub const BORDER: Color32 = Color32::from_rgb(0x1b, 0x3d, 0x24);
    /// 主数字：磷光绿
    pub const PRIMARY: Color32 = Color32::from_rgb(0x00, 0xff, 0x6a);
    /// 次要素（应用名、标签）
    pub const SECONDARY: Color32 = Color32::from_rgb(0x33, 0x93, 0x52);
    /// 上行 / 下行。上行用红（出来的是「我发出去了什么」，最该被注意到），下行用绿。
    pub const UP: Color32 = Color32::from_rgb(0xff, 0x7d, 0x6b);
    pub const DOWN: Color32 = Color32::from_rgb(0x00, 0xe0, 0x5a);
    /// 拦截数：整套绿里唯一的警示色
    pub const ALERT: Color32 = Color32::from_rgb(0xff, 0x4d, 0x4d);
    /// 波形区的底：比窗口底色更绿一档，像示波器/雷达的荧光屏
    pub const WAVE_BG: Color32 = Color32::from_rgb(0x09, 0x18, 0x0d);
    /// 8px 的低对比网格，不盖过低流量曲线。
    pub const GRID: Color32 = Color32::from_rgb(0x0b, 0x20, 0x10);
    /// 上行 / 下行之间的竖分隔线：深绿。
    /// 比盘边（#1b3d24）只亮一点——够看出是分组，又不跳出来抢数字的注意力。
    pub const DIVIDER: Color32 = Color32::from_rgb(0x1c, 0x45, 0x26);
}

pub use mx::{BG as MINI_BG, BORDER as MINI_BORDER};
pub const FOOT_COLOR: Color32 = Color32::from_rgb(0x2d, 0x8a, 0x4c);

/// 采样频率因数据源而异；显示实际点数，不把演示、断线或积累中的曲线报成 60s 实况。
pub fn paint_footer(p: &Painter, rect: Rect, status: &str, tone: Color32, samples: usize) {
    let label = format!("{status} · {samples} {}", crate::i18n::tr("采样点", "samples"));
    p.text(rect.left_bottom(), Align2::LEFT_BOTTOM, label, FontId::monospace(theme::font::MINI), tone);
}

/// 火柴盒要显示的那几个数。
#[derive(Clone, Debug, Default)]
pub struct MiniData {
    pub up_bps: f64,
    pub down_bps: f64,
    /// 这组速率的到达时间。旧数据不得再触发方向灯。
    pub sampled_at: Option<Instant>,
    /// 当前最忙的应用名（空 = 没有在传的）
    pub top_name: String,
    pub top_bps: f64,
    /// 最忙那个应用是下行更大（true）还是上行更大
    pub top_is_down: bool,
    /// 近 60 秒的全机上行，已归一化到 0..=1（与下行**共用**同一个峰值，两条线才可比）
    pub wave_up: Vec<f32>,
    /// 近 60 秒的全机下行，归一化口径同上
    pub wave_down: Vec<f32>,
    /// 生效中的拦截规则数
    pub blocked: u64,
}

// 列宽与速率无关，最右一格专留给拦截规则数。
const SEP_DX: f32 = 93.0;
const DOWN_DX: f32 = 99.0;
const NUM_SIZE: f32 = 15.5;

pub fn content_rect(full: Rect) -> Rect {
    Rect::from_min_max(full.min + vec2(15.0, 9.0), full.max - vec2(15.0, 8.0))
}

// 画图与点击使用同一组矩形。
pub fn expand_rect(rect: Rect) -> Rect {
    Rect::from_min_size(pos2(rect.right() - ICON, rect.top()), vec2(ICON, ICON))
}

pub fn pin_rect(rect: Rect) -> Rect {
    expand_rect(rect).translate(vec2(-ICON - ICON_GAP, 0.0))
}

/// 图钉：一条横帽 + 一根针身 + 一个尖。固定中时在帽两端加两道短竖线，
/// 像钉子被按下去——不用颜色也能分辨状态。
pub fn paint_pin(p: &Painter, rect: Rect, color: egui::Color32, pinned: bool) {
    let c = rect.center();
    let s = Stroke::new(1.2, color);
    // 斜 45°：正立的图钉（横帽 + 竖杆）看起来就是个字母 T，认不出来。
    // 针尖在左下，帽在右上。
    let inv_sqrt2 = std::f32::consts::FRAC_1_SQRT_2;
    let (ux, uy) = (inv_sqrt2, -inv_sqrt2);
    let tip = pos2(c.x - 3.6, c.y + 3.6);
    let head = pos2(c.x + 1.8, c.y - 1.8);
    // 针身
    p.line_segment([tip, head], s);
    // 尖：从针尖再延一小段（收成一点）
    p.line_segment(
        [tip, pos2(tip.x - 1.4, tip.y + 1.4)],
        Stroke::new(1.6, color),
    );
    // 帽：垂直于针身的一条短线
    let (vx, vy) = (inv_sqrt2, inv_sqrt2);
    let w = if pinned { 3.4 } else { 2.9 };
    p.line_segment(
        [
            pos2(head.x - vx * w, head.y - vy * w),
            pos2(head.x + vx * w, head.y + vy * w),
        ],
        if pinned { Stroke::new(1.8, color) } else { s },
    );
    // 钉住时再加一道平行短线：像被按进去的第二层帽
    if pinned {
        let off = 1.6;
        p.line_segment(
            [
                pos2(head.x - vx * w + ux * off, head.y - vy * w + uy * off),
                pos2(head.x + vx * w + ux * off, head.y + vy * w + uy * off),
            ],
            Stroke::new(1.2, color),
        );
    }
}

/// 展开图标：中心实心方块 + 四角向外的射线。
///
/// 与标题栏那个「中心块 + 四角角标」是同一套母题：一个是块被四角框住（收进火柴盒），
/// 一个是块向四角扩出去（弹回大窗）。两个都只用方块与直线。
pub fn paint_expand(p: &Painter, rect: Rect, color: egui::Color32) {
    let c = rect.center();
    // 视觉尺寸要与图钉对齐：图钉整体跨度约 10px，这里原来射线伸到 0.42×18 ≈ 15px，
    // 两个图标并排时一大一小很扎眼。缩到 0.30×18 ≈ 5.4 的半径，跨度约 11px。
    p.rect_filled(
        Rect::from_center_size(c, vec2(4.0, 4.0)),
        egui::CornerRadius::ZERO,
        color,
    );
    let s = Stroke::new(1.2, color);
    let inner = 3.2;
    let outer = rect.width() * 0.30;
    for (dx, dy) in [(-1.0, -1.0), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)] {
        p.line_segment(
            [
                pos2(c.x + dx * inner, c.y + dy * inner),
                pos2(c.x + dx * outer, c.y + dy * outer),
            ],
            s,
        );
    }
}

/// 画火柴盒内容。`rect` 是内容区（已扣掉外边距）。
pub fn paint(
    ui: &mut Ui,
    rect: Rect,
    d: &MiniData,
    expand_hot: bool,
    pin_hot: bool,
    pinned: bool,
    logo: Option<&egui::TextureHandle>,
) {
    let p = ui.painter();

    let left = rect.left();
    let top = rect.top();
    if let Some(tex) = logo {
        p.image(tex.id(), Rect::from_min_size(pos2(left, top + 3.5), vec2(15.0, 15.0)),
            Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
    }
    p.text(pos2(left + 21.0, top + 11.0), Align2::LEFT_CENTER,
        "SENTINEL", FontId::monospace(theme::font::TINY), mx::SECONDARY);

    let age = d.sampled_at.map(|sampled| sampled.elapsed());
    let up_level = lamp_level(d.up_bps, age);
    let down_level = lamp_level(d.down_bps, age);
    if up_level > 0.0 || down_level > 0.0 {
        ui.ctx().request_repaint_after(Duration::from_millis(50));
    }
    let cy = top + 36.0;
    for (x, arrow, rate, color, level) in [
        (left, "↑", d.up_bps, mx::UP, up_level),
        (left + DOWN_DX, "↓", d.down_bps, mx::DOWN, down_level),
    ] {
        let (value, unit) = rate_parts(rate);
        p.circle_filled(pos2(x + 2.0, cy), 1.7 + 0.8 * level, color.gamma_multiply(0.22 + 0.78 * level));
        p.text(pos2(x + 7.0, cy), Align2::LEFT_CENTER, arrow, FontId::monospace(theme::font::SMALL), color);
        p.text(pos2(x + 17.0, cy), Align2::LEFT_CENTER, value, FontId::monospace(NUM_SIZE), color);
        p.text(pos2(x + 66.0, cy + 1.0), Align2::LEFT_CENTER, unit, FontId::monospace(theme::font::MINI), mx::SECONDARY);
    }
    let sep = left + SEP_DX;
    p.line_segment([pos2(sep, cy - 6.5), pos2(sep, cy + 6.5)], Stroke::new(1.0, mx::DIVIDER));
    if d.blocked > 0 {
        let label = if d.blocked > 999 { "999+".into() } else { d.blocked.to_string() };
        let count = p.layout_no_wrap(label, FontId::monospace(theme::font::LABEL), mx::ALERT);
        let width = 20.0 + count.size().x;
        let badge = Rect::from_min_size(pos2(rect.right() - width, cy - 9.0), vec2(width, 18.0));
        p.rect_stroke(badge, 3, Stroke::new(1.0, mx::ALERT.gamma_multiply(0.45)), egui::StrokeKind::Inside);
        let c = pos2(badge.left() + 8.0, cy);
        p.circle_stroke(c, 3.5, Stroke::new(1.0, mx::ALERT));
        p.line_segment([c - vec2(2.5, 2.5), c + vec2(2.5, 2.5)], Stroke::new(1.0, mx::ALERT));
        p.galley(pos2(badge.left() + 15.0, cy - count.size().y / 2.0), count, mx::ALERT);
        ui.interact(badge, ui.id().with("mini_rule_count"), egui::Sense::hover())
            .on_hover_text(format!("{}: {}", crate::i18n::tr("拦截规则", "Block rules"), d.blocked));
    }

    let app_y = top + 55.0;
    let font = FontId::monospace(theme::font::LABEL);
    let label = p.text(pos2(left, app_y), Align2::LEFT_CENTER, crate::i18n::tr("最忙", "Top"), font.clone(), mx::SECONDARY);
    let start = label.right() + 7.0;
    if d.top_name.is_empty() || d.top_bps < 1.0 {
        p.text(pos2(start, app_y), Align2::LEFT_CENTER, "idle", font, mx::SECONDARY);
    } else {
        let (value, unit) = rate_parts(d.top_bps);
        let arrow = if d.top_is_down { "↓" } else { "↑" };
        let tail = p.text(pos2(rect.right(), app_y), Align2::RIGHT_CENTER,
            format!("{arrow} {value} {unit}"), font.clone(), mx::SECONDARY);
        let mut job = egui::text::LayoutJob::simple_singleline(d.top_name.clone(), font, mx::PRIMARY);
        job.wrap = egui::text::TextWrapping::truncate_at_width((tail.left() - 7.0 - start).max(0.0));
        let name = p.layout_job(job);
        p.galley(pos2(start, app_y - name.size().y / 2.0), name, mx::PRIMARY);
    }

    let wave_rect = Rect::from_min_size(pos2(left, top + 68.0), vec2(rect.width(), 30.0));
    p.rect_filled(wave_rect, 2, mx::WAVE_BG);
    let grid = Stroke::new(1.0, mx::GRID);
    let step = 8.0;

    let mut x = wave_rect.left() + step;
    while x < wave_rect.right() - 0.5 {
        p.line_segment(
            [pos2(x, wave_rect.top()), pos2(x, wave_rect.bottom())],
            grid,
        );
        x += step;
    }
    let mut y = wave_rect.top() + step;
    while y < wave_rect.bottom() - 0.5 {
        p.line_segment(
            [pos2(wave_rect.left(), y), pos2(wave_rect.right(), y)],
            grid,
        );
        y += step;
    }
    // 盘边
    p.rect_stroke(
        wave_rect,
        egui::CornerRadius::ZERO,
        Stroke::new(1.0, mx::BORDER),
        egui::StrokeKind::Inside,
    );

    let plot = wave_rect.shrink2(vec2(4.0, 3.0));

    sparkline(p, plot, &d.wave_down, mx::DOWN);
    sparkline(p, plot, &d.wave_up, mx::UP);

    // 右上角两个图标：左图钉、右展开。
    paint_expand(
        p,
        expand_rect(rect),
        if expand_hot {
            mx::PRIMARY
        } else {
            mx::SECONDARY
        },
    );
    paint_pin(
        p,
        pin_rect(rect),
        // 固定中就是「正在起作用」，用主色；未固定用次要色
        if pinned || pin_hot {
            mx::PRIMARY
        } else {
            mx::SECONDARY
        },
        pinned,
    );
}

/// 迷你折线。
fn sparkline(p: &Painter, rect: Rect, wave: &[f32], color: egui::Color32) {
    if rect.width() < 8.0 {
        return;
    }
    if wave.len() < 2 {
        // 还没攒够点：画一条贴底的暗线，让人看出「这里本来有波形、只是现在没流量」，
        // 而不是像少画了一块
        p.line_segment(
            [
                pos2(rect.left(), rect.bottom()),
                pos2(rect.right(), rect.bottom()),
            ],
            Stroke::new(1.0, mx::BORDER),
        );
        return;
    }
    let step = rect.width() / (wave.len() - 1) as f32;
    let mut prev = pos2(
        rect.left(),
        rect.bottom() - rect.height() * wave[0].clamp(0.0, 1.0),
    );
    for (i, v) in wave.iter().enumerate().skip(1) {
        let cur = pos2(
            rect.left() + step * i as f32,
            rect.bottom() - rect.height() * v.clamp(0.0, 1.0),
        );
        p.line_segment([prev, cur], Stroke::new(1.0, color));
        prev = cur;
    }
}

/// 格式化真实的字节速率；单位单列绘制，接近进位处也不撑宽列。
fn rate_parts(v: f64) -> (String, &'static str) {
    let mut n = v.max(0.0);
    for unit in ["B/s", "KB/s", "MB/s", "GB/s", "TB/s", "PB/s", "EB/s"] {
        if n < 999.95 {
            let value = if unit == "B/s" { format!("{n:.0}") } else { format!("{n:.1}") };
            return (value, unit);
        }
        n /= 1000.0;
    }
    (format!("{v:.0e}"), "B/s")
}

/// 上下行**共用**一个峰值归一化。
///
/// 两条线画在同一块里，各归一各的就没法比了——上行 1 KB/s 和下行 10 MB/s 都会顶到天花板，
/// 看上去一样高。共用峰值之后，谁大谁小一眼能看出来。
pub fn normalize_pair(up: &[f64], down: &[f64]) -> (Vec<f32>, Vec<f32>) {
    let peak = up
        .iter()
        .chain(down.iter())
        .copied()
        .fold(0.0_f64, f64::max);
    if peak <= 0.0 {
        return (vec![0.0; up.len()], vec![0.0; down.len()]);
    }
    let f = |v: &[f64]| v.iter().map(|x| (x / peak) as f32).collect::<Vec<f32>>();
    (f(up), f(down))
}

fn lamp_level(rate: f64, age: Option<Duration>) -> f32 {
    const PULSE: Duration = Duration::from_millis(250);
    match age {
        Some(age) if rate >= 1.0 && age < PULSE => 1.0 - age.as_secs_f32() / PULSE.as_secs_f32(),
        _ => 0.0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rendered_rows_leave_room_for_real_units_badge_and_footer() {
        let ctx = egui::Context::default();
        let full = Rect::from_min_size(pos2(0.0, 0.0), vec2(W, H));
        let rect = content_rect(full);
        let data = MiniData {
            up_bps: 999_900.0, down_bps: 95.0e9, top_bps: 95.0e9,
            blocked: u64::MAX, top_name: "very_long_进程_name.exe".repeat(10),
            ..Default::default()
        };
        let mut out = ctx.run_ui(Default::default(), |ui| {
            paint(ui, rect, &data, false, false, false, None);
            paint_footer(ui.painter(), rect, "Connecting · Stale", FOOT_COLOR, 120);
        });
        out.textures_delta.clear();
        let mut texts = Vec::new();
        let mut chart = None;
        for s in &out.shapes {
            match &s.shape {
                egui::Shape::Rect(r) if r.fill == mx::WAVE_BG => chart = Some(r.rect),
                egui::Shape::Text(t) => texts.push((t.galley.text(), t.visual_bounding_rect())),
                _ => {}
            }
        }
        let chart = chart.unwrap();
        assert_eq!(chart.height(), 30.0, "chart should not consume the footer");
        assert!(rect.bottom() - chart.bottom() >= 15.0);
        let footer = texts.iter().find(|(s, _)| s.starts_with("Connecting · Stale · 120")).unwrap().1;
        assert!(chart.bottom() + 3.0 <= footer.top() && footer.right() <= rect.right());
        assert!(texts.iter().any(|(s, _)| *s == "KB/s"));
        assert!(texts.iter().any(|(s, _)| *s == "GB/s"));
        for (i, (label, r)) in texts.iter().enumerate() {
            assert!(full.contains_rect(*r), "{label}: {r:?}");
            for (other, q) in &texts[i+1..] {
                assert!(!r.intersects(*q), "{label} overlaps {other}: {r:?} / {q:?}");
            }
        }
    }

    #[test]
    fn columns_stay_fixed_and_only_overlong_names_are_elided() {
        let ctx = egui::Context::default();
        let rect = content_rect(Rect::from_min_size(pos2(0.0, 0.0), vec2(W, H)));
        let mut positions = Vec::new();
        for (name, rate, long) in [("a.exe".into(), 1.0, false), ("后台常驻进程".repeat(20), 999_900.0, true)] {
            let data = MiniData { top_name: name, top_bps: rate, up_bps: rate, down_bps: rate, ..Default::default() };
            let mut out = ctx.run_ui(Default::default(), |ui| paint(ui, rect, &data, false, false, false, None));
            out.textures_delta.clear();
            let mut row = Vec::new();
            let mut name_found = false;
            let (value, unit) = rate_parts(rate);
            for shape in &out.shapes {
                if let egui::Shape::Text(t) = &shape.shape {
                    if t.galley.text() == data.top_name {
                        assert_eq!(t.galley.elided, long);
                        name_found = true;
                    } else if t.galley.text() == value || t.galley.text() == unit {
                        row.push(t.pos.x);
                    }
                }
            }
            assert!(name_found);
            assert_eq!(row.len(), 4);
            positions.push(row);
        }
        assert_eq!(positions[0], positions[1]);
    }

    #[test]
    fn idle_traffic_lamps_stay_dim() {
        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(
            egui::RawInput {
                time: Some(0.0),
                ..Default::default()
            },
            |ui| {
                let rect = Rect::from_min_size(pos2(10.0, 10.0), vec2(W, H));
                let data = MiniData {
                    up_bps: 0.8,
                    ..Default::default()
                };
                paint(ui, rect, &data, false, false, false, None);
            },
        );
        let lamps: Vec<_> = out
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::Shape::Circle(c) if c.radius < 3.0 => Some(c.fill),
                _ => None,
            })
            .collect();
        out.textures_delta.clear();
        assert_eq!(
            lamps,
            [mx::UP.gamma_multiply(0.22), mx::DOWN.gamma_multiply(0.22)]
        );
    }

    #[test]
    fn traffic_lamp_fades_after_each_sample_without_retriggering() {
        assert_eq!(lamp_level(0.99, Some(Duration::ZERO)), 0.0);
        assert_eq!(lamp_level(1.0, Some(Duration::ZERO)), 1.0);
        assert_eq!(lamp_level(1.0, Some(Duration::from_millis(125))), 0.5);
        assert_eq!(lamp_level(1.0, Some(Duration::from_millis(250))), 0.0);
        assert_eq!(lamp_level(1.0, None), 0.0);
    }

    #[test]
    fn byte_rates_carry_their_scale_and_time_unit() {
        for (v, number, unit) in [(0.0, "0", "B/s"), (-1.0, "0", "B/s"),
            (1234.0, "1.2", "KB/s"), (999_990.0, "1.0", "MB/s"), (2.5e9, "2.5", "GB/s")] {
            assert_eq!(rate_parts(v), (number.to_string(), unit));
        }
    }

    #[test]
    fn normalize_pair_shares_one_scale() {
        // 上行最大 100、下行最大 400 → 共用 400 这个峰值
        let (u, d) = normalize_pair(&[0.0, 100.0], &[200.0, 400.0]);
        assert_eq!(u, vec![0.0, 0.25], "上行不能被自己顶满");
        assert_eq!(d, vec![0.5, 1.0], "下行才是满格的那条");
        // 全 0 不能除以 0，也不能画出假波形
        let (u, d) = normalize_pair(&[0.0, 0.0], &[0.0, 0.0]);
        assert_eq!((u, d), (vec![0.0, 0.0], vec![0.0, 0.0]));
        // 全在上行时，下行应该是零线
        let (u, d) = normalize_pair(&[50.0], &[0.0]);
        assert_eq!((u, d), (vec![1.0], vec![0.0]));
    }



    /// 展开图标的热区必须整个落在窗口内，否则用户点不到那一角。
    #[test]
    fn both_icon_hotspots_sit_inside_the_box() {
        let rect = content_rect(Rect::from_min_size(pos2(0.0, 0.0), vec2(W, H)));
        assert_eq!((rect.left(), W - rect.right()), (15.0, 15.0));
        let e = expand_rect(rect);
        let p = pin_rect(rect);
        assert!(rect.contains_rect(e), "展开图标跑到内容区外了：{e:?}");
        assert!(rect.contains_rect(p), "图钉跑到内容区外了：{p:?}");
        assert!([e, p].iter().all(|r| r.width() >= 22.0 && r.height() >= 22.0), "热区太小不好点");
        // 两个不能重叠，否则点击会串
        assert!(!e.intersects(p), "展开与图钉的热区重叠了：{e:?} / {p:?}");
        assert!(e.left() >= p.right(), "原型从左至右为图钉、展开");
    }
}