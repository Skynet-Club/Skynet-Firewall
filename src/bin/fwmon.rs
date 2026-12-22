//! fwmon — 天网哨兵的主界面。普通用户身份运行，通过命名管道连接 SYSTEM 服务。
#![windows_subsystem = "windows"]

use fwcore::app::Sentinel;

fn main() -> eframe::Result {
    // 服务管理 CLI（install/uninstall/query/--once…）与账本 CLI 都要往控制台输出。
    let args: Vec<String> = std::env::args().skip(1).collect();
    let service_cli = is_service_cli(args.first().map(String::as_str));
    // 便携模式是 GUI 用 UAC 拉起、隐藏窗口跑的后端，不挂父控制台。
    let portable = args.first().map(String::as_str) == Some("portable");
    attach_parent_console((service_cli && !portable) || wants_ledger_cli());

    // 账本查询模式：不开窗口、不抢单实例锁（账本文件普通用户读得到）。
    if let Some(code) = ledger_cli() {
        std::process::exit(code);
    }
    // 服务管理：与 GUI 共用一个 exe，SCM 以 `"Skynet-Firewall.exe" run` 注册服务。
    if service_cli {
        std::process::exit(fwcore::service::cli_main());
    }

    install_gui_diagnostics();

    // 第二次双击叫回已有窗口，不再弹 UAC：GUI 永远不提权。
    // QA：FWMON_DEMO=1 时跳过单实例锁，让截图构建能和正在运行的正式实例并存。
    let demo = std::env::var("FWMON_DEMO").ok().as_deref() == Some("1");
    if !demo && !fwcore::tray::claim_single_instance() {
        eprintln!("天网哨兵已在运行，已唤回它的窗口");
        return Ok(());
    }

    let mut viewport = egui::ViewportBuilder::default()
        .with_inner_size([1280.0, 860.0])
        .with_min_inner_size([1024.0, 640.0])
        .with_title(fwcore::app_title())
        // 自己画标题栏：只有这样才能把外链图标放进标题那一行。
        // 代价是拖动、最小化/最大化/关闭都得自己实现（见 app::title_bar）。
        .with_decorations(false);
    // 任务栏/Alt-Tab 的窗口图标也从同一张 256px 图来。
    if let Some(icon) = fwcore::theme::window_icon() {
        viewport = viewport.with_icon(icon);
    }
    let options = eframe::NativeOptions {
        // 显式指定 glow：默认（wgpu）在多 viewport 下会 panic（字体图集越界）
        renderer: eframe::Renderer::Glow,
        viewport,
        ..Default::default()
    };

    let result = eframe::run_native(
        fwcore::app_title(),
        options,
        Box::new(move |cc| {
            let mut app = Sentinel::new(cc);
            // 托盘拿着 ctx：点菜单自己叫醒界面。QA 截图不建托盘，避免和正式实例抢图标。
            if !demo {
                app.attach_tray(fwcore::tray::start(cc.egui_ctx.clone()));
            }
            // 浮窗（火柴盒）自绘里已经 `request_repaint_after(120ms)` 做 LED 脉冲动画，
            // 只要它被画过一帧就会自续。这里不再加无条件 1Hz 心跳——那会让真实模式
            // 闲时每秒醒一次，破坏「靠新快照事件驱动、闲时彻底休眠」的约定。
            // 叫醒浮窗这件事改在托盘 Show / 进火柴盒时显式 request_repaint（见 app.rs）。
            Ok(Box::new(app))
        }),
    );

    if let Err(e) = &result {
        let msg = format!(
            "界面启动失败：{e}\n\n请先更新显卡驱动再试；如果仍然失败，把下面的日志发给开发者。\n日志：{}",
            crash_log_path().display()
        );
        write_crash_log(&format!("界面启动失败：{e}"));
        show_error_box(&msg);
    }

    if !demo {
        fwcore::tray::release_single_instance();
    }
    result
}

fn wants_ledger_cli() -> bool {
    std::env::args().skip(1).any(|a| a.starts_with("--ledger"))
}

/// 第一个参数是不是服务管理子命令。
fn is_service_cli(sub: Option<&str>) -> bool {
    matches!(
        sub,
        Some("install")
            | Some("upgrade")
            | Some("uninstall")
            | Some("start")
            | Some("stop")
            | Some("query")
            | Some("run")
            | Some("console")
            | Some("portable")
            | Some("--once")
            | Some("--release")
            | Some("--wfp-selftest")
    )
}

/// 崩溃时留日志并弹窗，避免 GUI（windows 子系统）无声闪退。
fn install_gui_diagnostics() {
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let msg = format!("天网哨兵遇到未处理的错误：{info}");
        write_crash_log(&format!(
            "{msg}\n{:?}",
            std::backtrace::Backtrace::force_capture()
        ));
        show_error_box(&format!(
            "{msg}\n\n崩溃日志：{}",
            crash_log_path().display()
        ));
        default_hook(info);
    }));
}

fn crash_log_path() -> std::path::PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("SkynetFirewall")
        .join("gui-crash.log")
}

fn write_crash_log(text: &str) {
    use std::io::Write;

    let path = crash_log_path();
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        let _ = writeln!(f, "=== {ts} ===\n{text}\n");
    }
}

fn show_error_box(text: &str) {
    use windows::core::PCWSTR;
    use windows::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR, MB_OK};

    let text_w: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let title_w: Vec<u16> = fwcore::app_title()
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    unsafe {
        MessageBoxW(
            None,
            PCWSTR(text_w.as_ptr()),
            PCWSTR(title_w.as_ptr()),
            MB_OK | MB_ICONERROR,
        );
    }
}

/// GUI 走 windows 子系统，正常启动不会再带一个控制台窗口。
/// 账本查询 / 服务管理要从终端看输出，带这类参数时才附着到父进程的控制台。
fn attach_parent_console(need: bool) {
    if !need {
        return;
    }
    use windows::Win32::System::Console::{AttachConsole, ATTACH_PARENT_PROCESS};
    unsafe {
        let _ = AttachConsole(ATTACH_PARENT_PROCESS);
    }
}

/// `Skynet-Firewall --ledger-top 24h` / `--ledger-tail 20`
///
/// 账本在 `%ProgramData%\SkynetFirewall\ledger`：管理员写、普通用户读，
/// 所以查历史不需要提权。
fn ledger_cli() -> Option<i32> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let flag = |name: &str| -> Option<String> {
        args.iter()
            .position(|a| a == name)
            .and_then(|i| args.get(i + 1))
            .cloned()
    };
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let led = fwcore::ledger::Ledger::new(fwcore::ledger::default_dir());

    if let Some(span) = flag("--ledger-top") {
        let Some(secs) = parse_span(&span) else {
            println!("看不懂这个时间范围：{span}（用 30m / 24h / 7d，或纯秒数）");
            return Some(2);
        };
        let since = now.saturating_sub(secs);
        let rows = led.top(now, since);
        if rows.is_empty() {
            println!(
                "{} → {}：账本里没有流量记录。",
                fwcore::ledger::fmt_time(since),
                fwcore::ledger::fmt_time(now)
            );
            println!("（服务要跑满一分钟才会落第一行；也可以先确认 fwservice 在运行）");
            return Some(0);
        }
        println!(
            "{} → {}，按总量排序：",
            fwcore::ledger::fmt_time(since),
            fwcore::ledger::fmt_time(now)
        );
        println!(
            "{}  {}  {}  {}",
            pad("应用", 24),
            pad_l("上行", 10),
            pad_l("下行", 10),
            pad_l("合计", 11)
        );
        // 同一个程序被两个用户跑（/usr/bin/python3.14 的 1000 与 1001）会在表里出现两行
        // 一模一样的名字，必须把 uid 标出来，否则看着像重复记账。
        let mut name_count: std::collections::HashMap<&str, usize> =
            std::collections::HashMap::new();
        for (_k, name, _, _) in &rows {
            *name_count.entry(name.as_str()).or_default() += 1;
        }
        let mut total = 0u64;
        for (key, name, up, down) in &rows {
            total += up + down;
            let label = if name_count.get(name.as_str()).copied().unwrap_or(0) > 1 {
                let uid = key.rsplit('#').next().unwrap_or("?");
                format!("{name} ({uid})")
            } else {
                name.clone()
            };
            println!(
                "{}  {}  {}  {}",
                pad(&short(&label, 24), 24),
                pad_l(&human(*up), 10),
                pad_l(&human(*down), 10),
                pad_l(&human(up + down), 11)
            );
        }
        println!(
            "{}  {}{}",
            pad("合计", 24),
            " ".repeat(21),
            pad_l(&human(total), 11)
        );
        return Some(0);
    }

    if let Some(n) = flag("--ledger-tail") {
        let n: usize = n.parse().unwrap_or(20).clamp(1, 500);
        let recs = led.tail(now, n);
        if recs.is_empty() {
            println!("账本还是空的。");
            return Some(0);
        }
        for r in recs {
            match r {
                fwcore::ledger::Record::Action {
                    ts,
                    actor,
                    what,
                    target,
                    detail,
                    ok,
                    ..
                } => println!(
                    "{}  {}  {:<8} {:<32} {}  {}",
                    fwcore::ledger::fmt_time(ts),
                    if actor == "ui" { "人" } else { "agent" },
                    what,
                    short(&target, 32),
                    if ok { "成功" } else { "失败" },
                    detail
                ),
                fwcore::ledger::Record::Flow {
                    ts, name, up, down, ..
                } => println!(
                    "{}  流量    {:<8} {:<32} ↑{} ↓{}",
                    fwcore::ledger::fmt_time(ts),
                    "flow",
                    short(&name, 32),
                    human(up),
                    human(down)
                ),
            }
        }
        return Some(0);
    }

    None
}

fn parse_span(s: &str) -> Option<u64> {
    let s = s.trim();
    let (num, mul) = match s.chars().last()? {
        'm' => (&s[..s.len() - 1], 60),
        'h' => (&s[..s.len() - 1], 3600),
        'd' => (&s[..s.len() - 1], 86_400),
        _ => (s, 1),
    };
    num.parse::<u64>().ok().map(|n| n * mul)
}

fn human(n: u64) -> String {
    const K: f64 = 1024.0;
    let f = n as f64;
    if f < K {
        format!("{n} B")
    } else if f < K * K {
        format!("{:.1} KB", f / K)
    } else if f < K * K * K {
        format!("{:.1} MB", f / (K * K))
    } else {
        format!("{:.2} GB", f / (K * K * K))
    }
}

fn short(s: &str, w: usize) -> String {
    if disp_width(s) <= w {
        return s.to_string();
    }
    let mut out = String::new();
    let mut used = 0;
    for c in s.chars() {
        let cw = if is_wide(c) { 2 } else { 1 };
        if used + cw > w - 2 {
            break;
        }
        out.push(c);
        used += cw;
    }
    out.push_str("..");
    out
}

fn disp_width(s: &str) -> usize {
    s.chars().map(|c| if is_wide(c) { 2 } else { 1 }).sum()
}

fn is_wide(c: char) -> bool {
    matches!(c as u32,
        0x1100..=0x115F | 0x2E80..=0xA4CF | 0xAC00..=0xD7A3 |
        0xF900..=0xFAFF | 0xFE30..=0xFE6F | 0xFF00..=0xFF60 |
        0xFFE0..=0xFFE6 | 0x20000..=0x3FFFD)
}

fn pad(s: &str, w: usize) -> String {
    format!("{}{}", s, " ".repeat(w.saturating_sub(disp_width(s))))
}

fn pad_l(s: &str, w: usize) -> String {
    format!("{}{}", " ".repeat(w.saturating_sub(disp_width(s))), s)
}
