//! fwhelper — 天网哨兵 Windows 版的采集 + 拦截进程，需要管理员权限。
//!
//! 协议：每秒往 stdout 写一行 JSON 快照；从 stdin 读一行 JSON 命令。
//! 不监听端口、不写数据库、不联网。
//!
//! 用法：
//!   fwhelper --once        打印一份快照就退出（排障用，不碰 WFP）
//!   fwhelper --release     清理 pid 文件（WFP 动态会话随进程退出自动摘除）
//!   fwhelper --wfp-selftest [exe]
//!                          管理员自检：给 exe 挂四条过滤器后立刻撤销
//!   fwhelper               正常服务模式（由 Skynet-Firewall 拉起）

use fwcore::ledger::{FlowBucket, Ledger, Record};
use fwcore::model::{now_unix, Cmd};
use fwcore::platform::windows::WindowsBackend;
use fwcore::platform::Backend;
use std::io::{BufRead, Write};
use std::sync::mpsc::{channel, Receiver, TryRecvError};
use std::time::Duration;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let flag = |name: &str| args.iter().any(|a| a == name);

    if flag("--release") {
        match fwcore::firewall::release_all() {
            Ok(()) => {
                println!("WFP 动态会话在进程退出时已自动摘除过滤器；用户意图仍保留在 rules.json")
            }
            Err(e) => {
                eprintln!("释放失败：{e}");
                std::process::exit(1);
            }
        }
        return;
    }

    if let Some(pos) = args.iter().position(|a| a == "--wfp-selftest") {
        let exe = args
            .get(pos + 1)
            .cloned()
            .or_else(|| {
                std::env::current_exe()
                    .ok()
                    .map(|p| p.display().to_string())
            })
            .unwrap_or_default();
        match fwcore::firewall::selftest(&exe) {
            Ok(()) => println!("WFP 自检通过：{exe} 的出站/入站过滤器已建立并立即撤销"),
            Err(e) => {
                eprintln!("WFP 自检失败：{e}");
                std::process::exit(1);
            }
        }
        return;
    }

    if flag("--once") {
        let mut be = WindowsBackend::new_observer();
        let mut snap = be.snapshot(0);
        snap.ts = now_unix();
        if let Some(note) = be.take_note() {
            snap.notice = Some(note);
        }
        println!(
            "{}",
            serde_json::to_string_pretty(&snap).unwrap_or_default()
        );
        return;
    }

    let mut be = WindowsBackend::new();
    let mut notice = be.take_note();
    let elevated = be.is_privileged();

    // 命令线程：GUI 关闭时管道断开，读端自然退出并投递 Quit。
    let (tx, rx): (_, Receiver<Cmd>) = channel();
    std::thread::spawn(move || {
        let stdin = std::io::stdin();
        for line in stdin.lock().lines() {
            let Ok(line) = line else { break };
            let line = line.trim().to_string();
            if line.is_empty() {
                continue;
            }
            match serde_json::from_str::<Cmd>(&line) {
                Ok(cmd) => {
                    if tx.send(cmd).is_err() {
                        break;
                    }
                }
                Err(e) => eprintln!("看不懂的命令：{e}"),
            }
        }
        let _ = tx.send(Cmd::Quit);
    });

    // 没提权就不写账本：ProgramData 是证据目录，不能让普通用户先把它建出来。
    let mut ledger = elevated.then(|| Ledger::new(fwcore::ledger::default_dir()));
    if let Some(l) = ledger.as_mut() {
        let _ = l.prune(now_unix(), 14);
    }
    let run_id = now_unix();
    let mut bucket = FlowBucket::new(run_id);
    let mut prev_totals: std::collections::HashMap<String, (u64, u64)> =
        std::collections::HashMap::new();
    let mut last = fwcore::model::Snapshot::default();
    let mut out = std::io::stdout();

    'sampling: loop {
        // 先处理命令，再采样：点了阻断，下一帧就该是生效后的样子。
        loop {
            let cmd = match rx.try_recv() {
                Ok(c) => c,
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    eprintln!("界面已断开，采集器退出");
                    break 'sampling;
                }
            };

            let (what, target, detail, ok, msg) = match cmd {
                Cmd::Block { key } => {
                    let found = last.apps.iter().find(|a| a.key == key);
                    let pids = found.map(|a| a.pids.clone()).unwrap_or_default();
                    let conns = found.map(|a| a.conn_list.clone()).unwrap_or_default();
                    match be.block(&key, &pids, &conns) {
                        Ok(()) => (
                            "block",
                            key.clone(),
                            format!("{} 个进程，{} 条连接", pids.len(), conns.len()),
                            true,
                            format!("已阻断（{} 个进程）", pids.len()),
                        ),
                        Err(e) => (
                            "block",
                            key.clone(),
                            e.to_string(),
                            false,
                            format!("阻断失败：{e}"),
                        ),
                    }
                }
                Cmd::Kill { key, exe } => {
                    let pids = last
                        .apps
                        .iter()
                        .find(|a| a.key == key)
                        .map(|a| a.pids.clone())
                        .unwrap_or_default();
                    let (msg, ok) = match kill_pids(&pids, &exe) {
                        Ok((0, 0)) => ("没有可关闭的进程（可能已退出）".to_string(), false),
                        Ok((n, skipped)) if skipped > 0 => (
                            format!("已强制结束 {n} 个进程（{skipped} 个 pid 已易主，跳过）"),
                            true,
                        ),
                        Ok((n, _)) => (format!("已强制结束 {n} 个进程"), true),
                        Err(e) => (format!("关闭进程失败：{e}"), false),
                    };
                    ("kill", key.clone(), exe, ok, msg)
                }
                Cmd::Unblock { key } => match be.unblock(&key) {
                    Ok(()) => (
                        "unblock",
                        key.clone(),
                        String::new(),
                        true,
                        "已解除阻断".to_string(),
                    ),
                    Err(e) => (
                        "unblock",
                        key.clone(),
                        e.to_string(),
                        false,
                        format!("解除失败：{e}"),
                    ),
                },
                Cmd::SetLevel { level } => (
                    "level",
                    format!("{level:?}").to_lowercase(),
                    String::new(),
                    false,
                    "Windows 第一版不做入站端口防护".to_string(),
                ),
                Cmd::Release => match be.release() {
                    Ok(()) => (
                        "release",
                        String::new(),
                        String::new(),
                        true,
                        "已放行当前规则（用户意图保留）".to_string(),
                    ),
                    Err(e) => (
                        "release",
                        String::new(),
                        e.to_string(),
                        false,
                        format!("放行失败：{e}"),
                    ),
                },
                Cmd::Quit => {
                    eprintln!("收到退出命令，采集器退出");
                    break 'sampling;
                }
            };
            notice = Some(msg);
            if let Some(l) = ledger.as_mut() {
                let _ = l.append(&Record::Action {
                    ts: now_unix(),
                    actor: "ui".to_string(),
                    what: what.to_string(),
                    target,
                    detail,
                    ok,
                });
            }
        }

        let mut snap = be.snapshot(0);
        snap.ts = now_unix();
        // 命令处理要用「上一帧」的 pid / 连接，先留一份。
        last = snap.clone();

        // 账本：增量进分钟桶，换分钟才落盘。首帧只立基线。
        let deltas = fwcore::ledger::flow_deltas(&mut prev_totals, &snap.apps);
        if prev_totals.len() > 64 {
            let live: std::collections::HashSet<String> =
                snap.apps.iter().map(|a| a.key.clone()).collect();
            prev_totals.retain(|k, _| live.contains(k));
        }
        if let Some(recs) = bucket.push(snap.ts, &deltas) {
            if let Some(l) = ledger.as_mut() {
                for r in recs {
                    let _ = l.append(&r);
                }
            }
        }

        if let Some(n) = notice.take() {
            snap.notice = Some(n);
        }
        if serde_json::to_writer(&mut out, &snap).is_err() {
            break;
        }
        if writeln!(out).is_err() || out.flush().is_err() {
            break; // 界面关了
        }
        std::thread::sleep(Duration::from_millis(1000));
    }

    if let Some(l) = ledger.as_mut() {
        for r in bucket.drain() {
            let _ = l.append(&r);
        }
    }
    let _ = be.release();
    fwcore::firewall::release_pid_file();
    if !elevated {
        eprintln!("提示：本次未以管理员运行，拦截规则不会生效");
    }
}

/// 结束进程。pid 会复用，先核对 exe 路径，宁可少关一个也不误杀。
///
/// Windows 没有 SIGTERM，这里用 `TerminateProcess` 强制结束；界面上有二次确认。
fn kill_pids(pids: &[i32], expect_exe: &str) -> Result<(usize, usize), String> {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{OpenProcess, TerminateProcess, PROCESS_TERMINATE};

    let mut killed = 0;
    let mut skipped = 0;
    for pid in pids {
        let pid = *pid as u32;
        if pid == 0 {
            continue;
        }
        let path = fwcore::platform::windows::process_exe(pid);
        let same = match &path {
            Some(p) => expect_exe.is_empty() || p.eq_ignore_ascii_case(expect_exe),
            None => false,
        };
        if !same {
            skipped += 1;
            continue;
        }
        let handle = match unsafe { OpenProcess(PROCESS_TERMINATE, false, pid) } {
            Ok(h) => h,
            Err(_) => {
                skipped += 1;
                continue;
            }
        };
        let ok = unsafe { TerminateProcess(handle, 1) }.is_ok();
        let _ = unsafe { CloseHandle(handle) };
        if ok {
            killed += 1;
        } else {
            skipped += 1;
        }
    }
    Ok((killed, skipped))
}
