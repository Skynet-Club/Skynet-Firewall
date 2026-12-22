//! 传感器页的三张卡：摄像头/麦克风/位置的使用记录、加速度计设备状态、历史会话账本。
//!
//! 从 `app/mod.rs` 拆出。纯展示，不碰 `Sentinel` 状态；文本截断与时长格式化复用 `widgets`。

use super::widgets::{fit_text, fmt_duration};
use crate::model::{SensorKind, Snapshot};
use crate::theme;
use egui::{Frame, Margin, RichText, Stroke, Ui};

pub(crate) fn sensor_card(ui: &mut Ui, kind: SensorKind, snap: &Snapshot, now: u64) {
    let entries: Vec<_> = snap.sensors.iter().filter(|s| s.kind == kind).collect();
    let any_active = entries.iter().any(|s| s.active);
    Frame::NONE
        .fill(theme::DOCK)
        .stroke(Stroke::new(1.0, theme::SEP))
        .inner_margin(Margin::same(12))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(RichText::new(kind.label()).size(theme::font::SECTION).color(theme::TEXT));
                ui.add_space(6.0);
                let (badge, color) = if any_active {
                    ("使用中", theme::DANGER)
                } else if entries.is_empty() {
                    ("无记录", theme::FAINT)
                } else {
                    ("最近使用", theme::FAINT)
                };
                ui.label(RichText::new(badge).size(theme::font::TINY).color(color));
                if kind == SensorKind::Location {
                    ui.label(
                        RichText::new("可能是 Wi-Fi/IP 定位，不一定是 GPS")
                            .size(theme::font::TINY)
                            .color(theme::FAINT),
                    );
                }
            });
            if entries.is_empty() {
                ui.add_space(4.0);
                ui.label(
                    RichText::new("没有检测到应用使用记录")
                        .size(theme::font::SMALL)
                        .color(theme::FAINT),
                );
                return;
            }
            ui.add_space(4.0);
            for u in entries.iter().take(12) {
                ui.horizontal(|ui| {
                    let dot = if u.active {
                        theme::DANGER
                    } else {
                        theme::FAINT
                    };
                    ui.label(RichText::new("●").size(theme::font::MICRO).color(dot));
                    ui.label(
                        RichText::new(if u.app_name.is_empty() {
                            "未知应用"
                        } else {
                            &u.app_name
                        })
                        .size(theme::font::BODY)
                        .color(theme::TEXT),
                    );
                    if !u.publisher.is_empty() {
                        ui.label(RichText::new(&u.publisher).size(theme::font::TINY).color(theme::FAINT));
                    }
                    if let Some(pid) = u.pid {
                        ui.label(
                            RichText::new(format!("PID {pid}"))
                                .size(theme::font::TINY)
                                .color(theme::FAINT),
                        );
                    }
                    if !u.user.is_empty() {
                        ui.label(RichText::new(&u.user).size(theme::font::TINY).color(theme::FAINT));
                    }
                    let text = if u.active {
                        format!("持续 {}", fmt_duration(now.saturating_sub(u.started_at)))
                    } else if let Some(stop) = u.stopped_at {
                        let dur = stop.saturating_sub(u.started_at);
                        format!(
                            "{}前 · 持续 {}",
                            fmt_duration(now.saturating_sub(stop)),
                            fmt_duration(dur)
                        )
                    } else {
                        format!("{}前", fmt_duration(now.saturating_sub(u.started_at)))
                    };
                    ui.label(RichText::new(text).size(theme::font::TINY).color(if u.active {
                        theme::WARN
                    } else {
                        theme::FAINT
                    }));
                });
                if !u.exe.is_empty() {
                    ui.add_space(1.0);
                    ui.label(
                        RichText::new(fit_text(&u.exe, ui.available_width(), 10.0))
                            .size(theme::font::TINY)
                            .color(theme::FAINT),
                    );
                }
                ui.add_space(4.0);
            }
        });
}

pub(crate) fn accelerometer_card(ui: &mut Ui, snap: &Snapshot) {
    let dev = snap
        .sensor_devices
        .iter()
        .find(|d| d.kind == SensorKind::Accelerometer);
    Frame::NONE
        .fill(theme::DOCK)
        .stroke(Stroke::new(1.0, theme::SEP))
        .inner_margin(Margin::same(12))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(SensorKind::Accelerometer.label())
                        .size(theme::font::SECTION)
                        .color(theme::TEXT),
                );
                ui.add_space(6.0);
                let (txt, color) = match dev {
                    Some(d) if d.present => (d.name.clone(), theme::OK),
                    Some(_) => ("未检测到设备".to_string(), theme::FAINT),
                    None => ("未检测到设备".to_string(), theme::FAINT),
                };
                ui.label(RichText::new(txt).size(theme::font::TINY).color(color));
                ui.label(
                    RichText::new("用户态只显示设备是否可用，不按应用归因")
                        .size(theme::font::TINY)
                        .color(theme::FAINT),
                );
            });
        });
}

pub(crate) fn sensor_history_card(ui: &mut Ui, snap: &Snapshot, now: u64) {
    Frame::NONE
        .fill(theme::DOCK)
        .stroke(Stroke::new(1.0, theme::SEP))
        .inner_margin(Margin::same(12))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(RichText::new("历史记录").size(theme::font::SECTION).color(theme::TEXT));
                ui.label(
                    RichText::new("服务账本里最近 50 条会话（只记录起止状态变化）")
                        .size(theme::font::TINY)
                        .color(theme::FAINT),
                );
            });
            if snap.sensor_history.is_empty() {
                ui.add_space(4.0);
                ui.label(RichText::new("暂无历史记录").size(theme::font::SMALL).color(theme::FAINT));
                return;
            }
            ui.add_space(4.0);
            for u in snap.sensor_history.iter().take(20) {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(u.kind.label())
                            .size(theme::font::LABEL)
                            .color(theme::ACCENT),
                    );
                    ui.label(
                        RichText::new(if u.app_name.is_empty() {
                            "未知应用"
                        } else {
                            &u.app_name
                        })
                        .size(theme::font::SMALL)
                        .color(theme::TEXT),
                    );
                    if let Some(pid) = u.pid {
                        ui.label(
                            RichText::new(format!("PID {pid}"))
                                .size(theme::font::TINY)
                                .color(theme::FAINT),
                        );
                    }
                    let when = if u.active {
                        format!(
                            "{}前开始 · 使用中 {}",
                            fmt_duration(now.saturating_sub(u.started_at)),
                            fmt_duration(now.saturating_sub(u.started_at))
                        )
                    } else if let Some(stop) = u.stopped_at {
                        format!(
                            "{}前开始 · 持续 {}",
                            fmt_duration(now.saturating_sub(u.started_at)),
                            fmt_duration(stop.saturating_sub(u.started_at))
                        )
                    } else {
                        format!("{}前开始", fmt_duration(now.saturating_sub(u.started_at)))
                    };
                    ui.label(RichText::new(when).size(theme::font::TINY).color(theme::FAINT));
                });
            }
        });
}
