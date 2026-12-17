//! fwservice — 天网哨兵的 Windows 服务宿主与安装工具。
//!
//! 用法：
//!   fwservice install        安装为 LocalSystem 自启动服务并启动（需要管理员）
//!   fwservice upgrade        停止 -> 重新注册 -> 启动（保留 rules/账本）
//!   fwservice uninstall      停止并删除服务（保留 rules/账本）
//!   fwservice start|stop     启停
//!   fwservice query          查询状态
//!   fwservice run            服务本体入口（由 SCM 调用）
//!   fwservice console        前台调试运行（需要管理员）
//!
//!   fwservice --once         打印一份快照就退出（不碰 WFP）
//!   fwservice --release      清理 pid 文件（WFP 动态会话随进程退出自动摘除）
//!   fwservice --wfp-selftest [exe]
//!                            管理员自检：给 exe 挂四条 WFP 过滤器后立刻撤销

use fwcore::platform::Backend;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let sub = args.first().map(String::as_str);

    let admin_cmd = matches!(
        sub,
        Some("install") | Some("upgrade") | Some("uninstall") | Some("start") | Some("stop")
    );
    if admin_cmd && fwcore::service::ensure_admin_and_rerun(&args) {
        return;
    }

    let result = match sub {
        Some("run") => {
            fwcore::service::install_panic_logger();
            fwcore::service::run_dispatcher().map(|()| "服务已退出".to_string())
        }
        Some("install") => fwcore::service::install().map(|()| "服务已安装并启动".to_string()),
        Some("upgrade") => (|| {
            let _ = fwcore::service::stop();
            let _ = fwcore::service::uninstall();
            fwcore::service::install()?;
            Ok("服务已升级并启动".to_string())
        })(),
        Some("uninstall") => {
            fwcore::service::uninstall().map(|()| "服务已卸载（rules 与账本保留）".to_string())
        }
        Some("start") => fwcore::service::start().map(|()| "服务已启动".to_string()),
        Some("stop") => fwcore::service::stop().map(|()| "服务已停止".to_string()),
        Some("query") => match fwcore::service::query() {
            Ok(Some(state)) => Ok(format!("服务状态：{state}")),
            Ok(None) => Ok("服务未安装".to_string()),
            Err(e) => Err(e),
        },
        Some("console") => {
            fwcore::service::install_panic_logger();
            println!("前台运行管道服务，Ctrl+C 结束");
            fwcore::service::run_console().map(|()| "服务已退出".to_string())
        }
        Some("--once") => once(),
        Some("--release") => fwcore::firewall::release_all().map(|()| {
            "WFP 动态会话在进程退出时已自动摘除过滤器；用户意图仍保留在 rules.json".to_string()
        }),
        Some("--wfp-selftest") => {
            let exe = args
                .get(1)
                .cloned()
                .or_else(|| {
                    std::env::current_exe()
                        .ok()
                        .map(|p| p.display().to_string())
                })
                .unwrap_or_default();
            fwcore::firewall::selftest(&exe)
                .map(|()| format!("WFP 自检通过：{exe} 的四条过滤器已建立并立即撤销"))
        }
        _ => {
            eprintln!(
                "用法：fwservice install|upgrade|uninstall|start|stop|query|run|console\n\
                 \x20     fwservice --once | --release | --wfp-selftest [exe]"
            );
            std::process::exit(2);
        }
    };

    match result {
        Ok(msg) => println!("{msg}"),
        Err(e) => {
            eprintln!("失败：{e}");
            std::process::exit(1);
        }
    }
}

fn once() -> Result<String, String> {
    let mut be = fwcore::platform::windows::WindowsBackend::new_observer();
    let mut snap = be.snapshot(0);
    snap.ts = fwcore::model::now_unix();
    if let Some(note) = be.take_note() {
        snap.notice = Some(note);
    }
    let (sensors, devices) = fwcore::sensors::collect(&snap);
    snap.sensors = sensors;
    snap.sensor_devices = devices;
    serde_json::to_string_pretty(&snap).map_err(|e| e.to_string())
}
