//! Windows 服务：把「采集 + 拦截」放在 LocalSystem 下常驻，GUI 以普通用户身份
//! 通过命名管道连接。
//!
//! 协议与 0.2 的 helper stdin/stdout 完全一致：服务每秒写一行 JSON 快照，
//! 客户端写一行 JSON 命令。好处：
//! - GUI 不再需要 UAC，也不再持有管理员 token；
//! - 关掉 GUI 后规则仍然生效（服务继续跑）；
//! - WFP 是 dynamic 会话，服务停止/退出时由内核自动摘过滤器。
//!
//! 权限边界：服务注册为 `LocalSystem`，安装/卸载/启停需要管理员；
//! 管道 ACL 允许本机 `Authenticated Users` 读写，服务进程本身仍以 SYSTEM 做所有动作。

use crate::i18n::tr;
use crate::ledger::{FlowBucket, Ledger, Record};
use crate::model::{now_unix, Cmd, Snapshot};
use crate::platform::windows::WindowsBackend;
use crate::platform::Backend;
use std::mem::size_of;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::time::{Duration, Instant};

use windows::core::{w, PCWSTR, PWSTR};
use windows::Win32::Foundation::{
    CloseHandle, GetLastError, LocalFree, ERROR_PIPE_CONNECTED, GENERIC_READ, GENERIC_WRITE,
    HANDLE, HLOCAL,
};
use windows::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows::Win32::Security::PSECURITY_DESCRIPTOR;
use windows::Win32::Security::SECURITY_ATTRIBUTES;
use windows::Win32::Storage::FileSystem::{
    CreateFileW, ReadFile, WriteFile, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_NONE, OPEN_EXISTING,
    PIPE_ACCESS_DUPLEX,
};
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PeekNamedPipe, PIPE_READMODE_BYTE,
    PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_UNLIMITED_INSTANCES, PIPE_WAIT,
};
use windows::Win32::System::Services::{
    ChangeServiceConfig2W, ControlService, CreateServiceW, DeleteService, OpenSCManagerW,
    OpenServiceW, QueryServiceStatusEx, RegisterServiceCtrlHandlerExW, SetServiceStatus,
    StartServiceCtrlDispatcherW, StartServiceW, SC_ACTION, SC_ACTION_RESTART, SC_MANAGER_CONNECT,
    SC_MANAGER_CREATE_SERVICE, SC_STATUS_PROCESS_INFO, SERVICE_ACCEPT_SHUTDOWN,
    SERVICE_ACCEPT_STOP, SERVICE_ALL_ACCESS, SERVICE_AUTO_START, SERVICE_CONFIG_DESCRIPTION,
    SERVICE_CONFIG_FAILURE_ACTIONS, SERVICE_CONTROL_SHUTDOWN, SERVICE_CONTROL_STOP,
    SERVICE_DESCRIPTIONW, SERVICE_ERROR_NORMAL, SERVICE_FAILURE_ACTIONSW, SERVICE_QUERY_STATUS,
    SERVICE_RUNNING, SERVICE_START, SERVICE_START_PENDING, SERVICE_STATUS,
    SERVICE_STATUS_CURRENT_STATE, SERVICE_STATUS_HANDLE, SERVICE_STATUS_PROCESS, SERVICE_STOP,
    SERVICE_STOPPED, SERVICE_STOP_PENDING, SERVICE_TABLE_ENTRYW, SERVICE_WIN32_OWN_PROCESS,
};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

pub const SERVICE_NAME: &str = "skynet-firewall";
/// 服务显示名（安装时写入 SCM；跟随安装时的界面语言）。
pub fn display_name() -> &'static str {
    tr("天网哨兵 Skynet Firewall", "Skynet Firewall")
}
pub const PIPE_NAME: &str = r"\\.\pipe\skynet-firewall";

static STOP: AtomicBool = AtomicBool::new(false);
static STATUS_HANDLE: AtomicIsize = AtomicIsize::new(0);

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// 服务没有控制台，崩溃时把原因写到 ProgramData，方便现场排查。
pub fn install_panic_logger() {
    std::panic::set_hook(Box::new(|info| {
        use std::io::Write;
        let dir = std::env::var_os("ProgramData")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(std::env::temp_dir)
            .join("SkynetFirewall");
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("service-crash.log");
        let ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
        {
            let _ = writeln!(
                f,
                "=== {ts} ===\n{info}\n{:?}\n",
                std::backtrace::Backtrace::force_capture()
            );
        }
    }));
}

// ============================================================================
// 服务本体
// ============================================================================

pub fn run_dispatcher() -> Result<(), String> {
    let mut name = wide(SERVICE_NAME);
    let table = [
        SERVICE_TABLE_ENTRYW {
            lpServiceName: PWSTR(name.as_mut_ptr()),
            lpServiceProc: Some(service_main),
        },
        SERVICE_TABLE_ENTRYW {
            lpServiceName: PWSTR::null(),
            lpServiceProc: None,
        },
    ];
    unsafe { StartServiceCtrlDispatcherW(table.as_ptr()) }
        .map_err(|e| crate::tfmt!("StartServiceCtrlDispatcher 失败：{e}", "StartServiceCtrlDispatcher failed: {e}"))
}

unsafe extern "system" fn service_main(_argc: u32, _argv: *mut PWSTR) {
    let name = wide(SERVICE_NAME);
    match unsafe { RegisterServiceCtrlHandlerExW(PCWSTR(name.as_ptr()), Some(handler), None) } {
        Ok(h) => STATUS_HANDLE.store(h.0 as isize, Ordering::SeqCst),
        Err(_) => return,
    }
    set_status(SERVICE_START_PENDING, 0, 3000);
    STOP.store(false, Ordering::SeqCst);
    set_status(
        SERVICE_RUNNING,
        SERVICE_ACCEPT_STOP | SERVICE_ACCEPT_SHUTDOWN,
        0,
    );
    run_server();
    set_status(SERVICE_STOPPED, 0, 0);
}

unsafe extern "system" fn handler(
    control: u32,
    _event_type: u32,
    _event: *mut core::ffi::c_void,
    _ctx: *mut core::ffi::c_void,
) -> u32 {
    if control == SERVICE_CONTROL_STOP || control == SERVICE_CONTROL_SHUTDOWN {
        STOP.store(true, Ordering::SeqCst);
        set_status(SERVICE_STOP_PENDING, 0, 5000);
        // 服务线程可能正阻塞在 ConnectNamedPipe。自己连一下管道把它叫醒。
        poke_pipe();
    }
    0
}

fn set_status(state: SERVICE_STATUS_CURRENT_STATE, accepted: u32, wait_hint: u32) {
    let raw = STATUS_HANDLE.load(Ordering::SeqCst);
    if raw == 0 {
        return;
    }
    let status = SERVICE_STATUS {
        dwServiceType: SERVICE_WIN32_OWN_PROCESS,
        dwCurrentState: state,
        dwControlsAccepted: accepted,
        dwWin32ExitCode: 0,
        dwServiceSpecificExitCode: 0,
        dwCheckPoint: 0,
        dwWaitHint: wait_hint,
    };
    unsafe {
        let _ = SetServiceStatus(
            SERVICE_STATUS_HANDLE(raw as *mut core::ffi::c_void),
            &status,
        );
    }
}

fn poke_pipe() {
    let name = wide(PIPE_NAME);
    if let Ok(h) = unsafe {
        CreateFileW(
            PCWSTR(name.as_ptr()),
            GENERIC_READ.0 | GENERIC_WRITE.0,
            FILE_SHARE_NONE,
            None,
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            None,
        )
    } {
        let _ = unsafe { CloseHandle(h) };
    }
}

fn run_server() {
    let mut backend = WindowsBackend::new();
    while !STOP.load(Ordering::SeqCst) {
        let pipe = match create_pipe() {
            Ok(h) => h,
            Err(e) => {
                eprintln!("{}", crate::tfmt!("创建命名管道失败：{e}", "CreateNamedPipe failed: {e}"));
                std::thread::sleep(Duration::from_millis(500));
                continue;
            }
        };
        let connected = match unsafe { ConnectNamedPipe(pipe, None) } {
            Ok(()) => true,
            Err(e) => (e.code().0 as u32 & 0xFFFF) == ERROR_PIPE_CONNECTED.0,
        };
        if STOP.load(Ordering::SeqCst) {
            let _ = unsafe { CloseHandle(pipe) };
            break;
        }
        if connected {
            eprintln!("{}", crate::tfmt!("客户端已连接", "Client connected"));
            serve_client(pipe, &mut backend);
            eprintln!("{}", crate::tfmt!("客户端已断开", "Client disconnected"));
            let _ = unsafe { DisconnectNamedPipe(pipe) };
        }
        let _ = unsafe { CloseHandle(pipe) };
        if !connected {
            std::thread::sleep(Duration::from_millis(200));
        }
    }
    let _ = backend.release();
}

fn create_pipe() -> Result<HANDLE, String> {
    let mut sd = PSECURITY_DESCRIPTOR::default();
    // SYSTEM / Administrators 全权，普通已认证用户读写。管道只在本机。
    let sddl = wide("D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;GRGW;;;AU)");
    unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            PCWSTR(sddl.as_ptr()),
            SDDL_REVISION_1,
            &mut sd,
            None,
        )
    }
    .map_err(|e| crate::tfmt!("解析管道 ACL 失败：{e}", "Failed to parse pipe ACL: {e}"))?;

    let sa = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: sd.0,
        bInheritHandle: false.into(),
    };
    let name = wide(PIPE_NAME);
    let result = unsafe {
        CreateNamedPipeW(
            PCWSTR(name.as_ptr()),
            PIPE_ACCESS_DUPLEX,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            PIPE_UNLIMITED_INSTANCES,
            1 << 20,
            1 << 20,
            0,
            Some(&sa),
        )
    };
    let _ = unsafe { LocalFree(Some(HLOCAL(sd.0))) };
    if result.is_invalid() {
        let code = unsafe { GetLastError() };
        Err(crate::tfmt!("CreateNamedPipe 失败（Win32 {}）", "CreateNamedPipe failed (Win32 {})", code.0))
    } else {
        Ok(result)
    }
}

fn serve_client(pipe: HANDLE, backend: &mut WindowsBackend) {
    let mut notice = backend.take_note();
    let mut last = Snapshot::default();
    let mut buf: Vec<u8> = Vec::new();
    // 复用序列化缓冲，避免每秒分配一整块 JSON。
    let mut line: Vec<u8> = Vec::with_capacity(64 * 1024);
    let mut last_send = Instant::now() - Duration::from_secs(2);

    let mut ledger = Some(Ledger::new(crate::ledger::default_dir()));
    if let Some(l) = ledger.as_mut() {
        let _ = l.prune(now_unix(), 14);
    }
    let mut bucket = FlowBucket::new(now_unix());
    let mut prev_totals: std::collections::HashMap<String, (u64, u64)> =
        std::collections::HashMap::new();
    let mut sensor_ledger = Some(crate::sensors::SensorLedger::new(
        crate::ledger::default_dir(),
    ));
    // 传感器要枚举所有用户的 ConsentStore 注册表（~20ms/次），2 秒一刷就够，
    // 其余帧复用上一份；连接/速率仍按 500ms 实时采样。
    const SENSOR_TTL: Duration = Duration::from_secs(2);
    let mut sensors_cache: Option<(
        Instant,
        Vec<crate::model::SensorUsage>,
        Vec<crate::model::SensorDevice>,
    )> = None;
    let mut privacy = crate::privacy::PrivacyGuard::new(crate::firewall::data_dir());

    loop {
        if STOP.load(Ordering::SeqCst) {
            break;
        }
        // 本轮是否处理过命令：处理过就立刻推一帧快照，别让用户干等下一个 500ms tick。
        let mut cmd_handled = false;

        // 读命令（非阻塞）
        let mut avail = 0u32;
        if unsafe { PeekNamedPipe(pipe, None, 0, None, Some(&mut avail), None) }.is_err() {
            break;
        }
        if avail > 0 {
            let mut tmp = [0u8; 8192];
            let mut got = 0u32;
            if unsafe { ReadFile(pipe, Some(&mut tmp), Some(&mut got), None) }.is_err() {
                break;
            }
            buf.extend_from_slice(&tmp[..got as usize]);
            while let Some(pos) = buf.iter().position(|&b| b == b'\n') {
                let line = String::from_utf8_lossy(&buf[..pos]).trim().to_string();
                buf.drain(..=pos);
                if line.is_empty() {
                    continue;
                }
                match serde_json::from_str::<Cmd>(&line) {
                    Ok(Cmd::Quit) => return,
                    Ok(cmd) => {
                        handle_cmd(cmd, backend, &last, &mut notice, &mut ledger, &mut privacy);
                        cmd_handled = true;
                    }
                    Err(e) => eprintln!("{}", crate::tfmt!("看不懂的命令：{e}", "Unrecognized command: {e}")),
                }
            }
        }

        // 处理过命令就立刻推一帧（把 WFP 改动的结果/notice 马上回给界面），
        // 否则按 500ms 节奏推。
        if cmd_handled || last_send.elapsed() >= Duration::from_millis(500) {
            let mut snap = backend.snapshot(0);
            snap.ts = now_unix();
            let need_sensors = sensors_cache
                .as_ref()
                .is_none_or(|(at, _, _)| at.elapsed() >= SENSOR_TTL);
            let (sensors, sensor_devices) = if need_sensors {
                let (s, d) = crate::sensors::collect(&snap);
                sensors_cache = Some((Instant::now(), s.clone(), d.clone()));
                (s, d)
            } else {
                let (_, s, d) = sensors_cache.as_ref().unwrap();
                (s.clone(), d.clone())
            };
            snap.sensors = sensors;
            snap.sensor_devices = sensor_devices;
            if let Some(sl) = sensor_ledger.as_mut() {
                let hist = sl.update(snap.ts, &snap.sensors);
                snap.sensor_history = hist;
            }
            let now = snap.ts;
            let fg = crate::platform::foreground_pid();
            let actions = privacy.tick(now, &snap, fg);
            snap.notice = apply_privacy_actions(actions, backend, &mut ledger, Some(&mut snap));
            snap.consent = privacy.pending().cloned();
            snap.privacy_rules = privacy.rules();

            let deltas = crate::ledger::flow_deltas(&mut prev_totals, &snap.apps);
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
                snap.notice = Some(match snap.notice.take() {
                    Some(privacy_error) => format!("{n}；{privacy_error}"),
                    None => n,
                });
            }
            line.clear();
            if serde_json::to_writer(&mut line, &snap).is_err() {
                break;
            }
            line.push(b'\n');
            if !write_all(pipe, &line) {
                break;
            }
            // 命令处理要用上一帧；这里直接移动，不再深拷贝整份 Snapshot。
            last = snap;
            last_send = Instant::now();
        }

        std::thread::sleep(Duration::from_millis(100));
    }

    if let Some(l) = ledger.as_mut() {
        for r in bucket.drain() {
            let _ = l.append(&r);
        }
    }
}

fn apply_privacy_actions(
    actions: Vec<crate::privacy::PrivacyAction>,
    backend: &mut WindowsBackend,
    ledger: &mut Option<Ledger>,
    mut snap: Option<&mut Snapshot>,
) -> Option<String> {
    use crate::privacy::PrivacyAction;
    let mut failure = None;
    for a in actions {
        match a {
            PrivacyAction::Block { key, pids, why } => {
                let result = backend.block(&key, &pids, &[]);
                if let Some(s) = snap.as_deref_mut() {
                    s.rule_count = backend.rule_count();
                    if let Some(app) = s.apps.iter_mut().find(|x| x.key == key) {
                        backend.sync_app_rule_state(app);
                    }
                }
                let ok = result.is_ok();
                let detail = match result {
                    Ok(()) => why,
                    Err(e) => {
                        failure = Some(crate::tfmt!("隐私保护阻断失败：{e}", "Privacy block failed: {e}"));
                        format!("{why}；{e}")
                    }
                };
                if let Some(l) = ledger.as_mut() {
                    let _ = l.append(&Record::Action {
                        ts: now_unix(),
                        actor: "privacy".into(),
                        what: "privacy_block".into(),
                        target: key,
                        detail,
                        ok,
                    });
                }
            }
            PrivacyAction::Unblock { key } => {
                let result = backend.unblock(&key);
                if let Some(s) = snap.as_deref_mut() {
                    s.rule_count = backend.rule_count();
                    if let Some(app) = s.apps.iter_mut().find(|x| x.key == key) {
                        backend.sync_app_rule_state(app);
                    }
                }
                if let Err(e) = result {
                    failure = Some(crate::tfmt!("隐私保护解除阻断失败：{e}", "Privacy unblock failed: {e}"));
                }
            }
            PrivacyAction::Log {
                what,
                target,
                detail,
            } => {
                if let Some(l) = ledger.as_mut() {
                    let _ = l.append(&Record::Action {
                        ts: now_unix(),
                        actor: "privacy".into(),
                        what,
                        target,
                        detail,
                        ok: true,
                    });
                }
            }
        }
    }
    failure
}

fn handle_cmd(
    cmd: Cmd,
    backend: &mut WindowsBackend,
    last: &Snapshot,
    notice: &mut Option<String>,
    ledger: &mut Option<Ledger>,
    privacy: &mut crate::privacy::PrivacyGuard,
) {
    let (what, target, detail, ok, msg) = match cmd {
        Cmd::Block { key } => {
            let found = last.apps.iter().find(|a| a.key == key);
            let pids = found.map(|a| a.pids.clone()).unwrap_or_default();
            let conns = found.map(|a| a.conn_list.clone()).unwrap_or_default();
            match backend.block(&key, &pids, &conns) {
                Ok(()) => (
                    "block",
                    key.clone(),
                    crate::tfmt!("{} 个进程，{} 条连接", "{} processes, {} connections", pids.len(), conns.len()),
                    true,
                    crate::tfmt!("已阻断（{} 个进程）", "Blocked ({} processes)", pids.len()),
                ),
                Err(e) => (
                    "block",
                    key.clone(),
                    e.to_string(),
                    false,
                    crate::tfmt!("阻断失败：{e}", "Block failed: {e}"),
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
                Ok((0, 0)) => (tr("没有可关闭的进程（可能已退出）", "No process to close (it may have exited)").to_string(), false),
                Ok((n, skipped)) if skipped > 0 => (
                    crate::tfmt!("已强制结束 {n} 个进程（{skipped} 个 pid 已易主，跳过）", "Force-closed {n} processes ({skipped} pids reused, skipped)"),
                    true,
                ),
                Ok((n, _)) => (crate::tfmt!("已强制结束 {n} 个进程", "Force-closed {n} processes"), true),
                Err(e) => (crate::tfmt!("关闭进程失败：{e}", "Failed to close process: {e}"), false),
            };
            ("kill", key.clone(), exe, ok, msg)
        }
        Cmd::Unblock { key } => match backend.unblock(&key) {
            Ok(()) => (
                "unblock",
                key.clone(),
                String::new(),
                true,
                tr("已解除阻断", "Unblocked").to_string(),
            ),
            Err(e) => (
                "unblock",
                key.clone(),
                e.to_string(),
                false,
                crate::tfmt!("解除失败：{e}", "Unblock failed: {e}"),
            ),
        },
        Cmd::SetLevel { level } => (
            "level",
            format!("{level:?}").to_lowercase(),
            String::new(),
            false,
            tr("Windows 版暂不支持入站端口防护", "Inbound port protection is not supported on Windows yet").to_string(),
        ),
        Cmd::ConsentDecision { id, allow } => {
            let actions = privacy.decide(id, allow, now_unix());
            let failure = apply_privacy_actions(actions, backend, ledger, None);
            (
                if allow {
                    "privacy_allow"
                } else {
                    "privacy_deny"
                },
                format!("#{id}"),
                failure.clone().unwrap_or_default(),
                failure.is_none(),
                if let Some(e) = failure {
                    e
                } else if allow {
                    tr("已允许该应用上传（已记住选择）", "Upload allowed for this app (choice remembered)").to_string()
                } else {
                    tr("已拦截该应用上传（已记住选择）", "Upload blocked for this app (choice remembered)").to_string()
                },
            )
        }
        Cmd::PrivacySet { app, allow } => {
            privacy.set_rule(&app, allow);
            let detail = match allow {
                Some(true) => "allow",
                Some(false) => "deny",
                None => "revoke",
            };
            (
                "privacy_set",
                app,
                detail.to_string(),
                true,
                tr("已更新上传授权规则", "Upload permission rule updated").to_string(),
            )
        }
        // 服务模式下 GUI 关闭不应该解除防护；规则留给服务继续执行。
        Cmd::Release => (
            "release",
            String::new(),
            String::new(),
            true,
            tr("服务继续运行，过滤规则保持生效", "Service keeps running; filters stay active").to_string(),
        ),
        Cmd::Quit => return,
    };

    *notice = Some(msg);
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

fn write_all(pipe: HANDLE, bytes: &[u8]) -> bool {
    let mut off = 0usize;
    while off < bytes.len() {
        let mut written = 0u32;
        if unsafe { WriteFile(pipe, Some(&bytes[off..]), Some(&mut written), None) }.is_err() {
            return false;
        }
        if written == 0 {
            return false;
        }
        off += written as usize;
    }
    true
}

fn kill_pids(pids: &[i32], expect_exe: &str) -> Result<(usize, usize), String> {
    use windows::Win32::System::Threading::{OpenProcess, TerminateProcess, PROCESS_TERMINATE};

    let mut killed = 0;
    let mut skipped = 0;
    for pid in pids {
        let pid = *pid as u32;
        if pid == 0 {
            continue;
        }
        let path = crate::platform::windows::process_exe(pid);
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

// ============================================================================
// 安装 / 卸载 / 启停
// ============================================================================

pub fn install() -> Result<(), String> {
    let scm = open_scm(SC_MANAGER_CREATE_SERVICE | SC_MANAGER_CONNECT)?;
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let bin = format!("\"{}\" run", exe.display());
    let name = wide(SERVICE_NAME);
    let display = wide(display_name());
    let bin_w = wide(&bin);

    let service = unsafe {
        CreateServiceW(
            scm,
            PCWSTR(name.as_ptr()),
            PCWSTR(display.as_ptr()),
            SERVICE_ALL_ACCESS,
            SERVICE_WIN32_OWN_PROCESS,
            SERVICE_AUTO_START,
            SERVICE_ERROR_NORMAL,
            PCWSTR(bin_w.as_ptr()),
            PCWSTR::null(),
            None,
            PCWSTR::null(),
            PCWSTR::null(),
            PCWSTR::null(),
        )
    };
    let service = match service {
        Ok(h) => h,
        Err(e) => {
            let _ = unsafe { windows::Win32::System::Services::CloseServiceHandle(scm) };
            return Err(crate::tfmt!("创建服务失败（可能已安装）：{e}", "Failed to create service (maybe already installed): {e}"));
        }
    };

    let mut desc = wide(tr("联网进程观测与按应用 WFP 阻断", "Network process observation and per-app WFP blocking"));
    let desc = SERVICE_DESCRIPTIONW {
        lpDescription: PWSTR(desc.as_mut_ptr()),
    };
    let _ = unsafe {
        ChangeServiceConfig2W(
            service,
            SERVICE_CONFIG_DESCRIPTION,
            Some(&desc as *const _ as *const core::ffi::c_void),
        )
    };

    // 服务崩溃后让 SCM 自动拉起：5s / 10s / 30s，24 小时重置计数。
    // 家庭版没有组策略，但服务恢复动作是 SCM 自带能力，不依赖 SKU。
    let mut actions = [
        SC_ACTION {
            Type: SC_ACTION_RESTART,
            Delay: 5_000,
        },
        SC_ACTION {
            Type: SC_ACTION_RESTART,
            Delay: 10_000,
        },
        SC_ACTION {
            Type: SC_ACTION_RESTART,
            Delay: 30_000,
        },
    ];
    let failure = SERVICE_FAILURE_ACTIONSW {
        dwResetPeriod: 86_400,
        lpRebootMsg: PWSTR::null(),
        lpCommand: PWSTR::null(),
        cActions: actions.len() as u32,
        lpsaActions: actions.as_mut_ptr(),
    };
    let _ = unsafe {
        ChangeServiceConfig2W(
            service,
            SERVICE_CONFIG_FAILURE_ACTIONS,
            Some(&failure as *const _ as *const core::ffi::c_void),
        )
    };
    let _ = unsafe { windows::Win32::System::Services::CloseServiceHandle(service) };
    let _ = unsafe { windows::Win32::System::Services::CloseServiceHandle(scm) };

    start()
}

pub fn uninstall() -> Result<(), String> {
    let _ = stop();
    let scm = open_scm(SC_MANAGER_CONNECT)?;
    let name = wide(SERVICE_NAME);
    let service = unsafe { OpenServiceW(scm, PCWSTR(name.as_ptr()), SERVICE_ALL_ACCESS) };
    let result = match service {
        Ok(h) => {
            let r = unsafe { DeleteService(h) }.map_err(|e| crate::tfmt!("删除服务失败：{e}", "Failed to delete service: {e}"));
            let _ = unsafe { windows::Win32::System::Services::CloseServiceHandle(h) };
            r
        }
        Err(e) => Err(crate::tfmt!("打开服务失败：{e}", "Failed to open service: {e}")),
    };
    if result.is_ok() {
        // DeleteService 是标记删除；SCM 真正移除前 CreateService 会报「marked for deletion」。
        for _ in 0..50 {
            let probe = unsafe { OpenServiceW(scm, PCWSTR(name.as_ptr()), SERVICE_QUERY_STATUS) };
            match probe {
                Ok(h) => {
                    let _ = unsafe { windows::Win32::System::Services::CloseServiceHandle(h) };
                    std::thread::sleep(Duration::from_millis(100));
                }
                Err(_) => break,
            }
        }
    }
    let _ = unsafe { windows::Win32::System::Services::CloseServiceHandle(scm) };
    result
}

pub fn start() -> Result<(), String> {
    let scm = open_scm(SC_MANAGER_CONNECT)?;
    let name = wide(SERVICE_NAME);
    let service = unsafe {
        OpenServiceW(
            scm,
            PCWSTR(name.as_ptr()),
            SERVICE_START | SERVICE_QUERY_STATUS,
        )
    };
    let result = match service {
        Ok(h) => {
            let r = unsafe { StartServiceW(h, None) }.map_err(|e| crate::tfmt!("启动服务失败：{e}", "Failed to start service: {e}"));
            let _ = unsafe { windows::Win32::System::Services::CloseServiceHandle(h) };
            r
        }
        Err(e) => Err(crate::tfmt!("打开服务失败：{e}", "Failed to open service: {e}")),
    };
    let _ = unsafe { windows::Win32::System::Services::CloseServiceHandle(scm) };
    result
}

pub fn stop() -> Result<(), String> {
    let scm = open_scm(SC_MANAGER_CONNECT)?;
    let name = wide(SERVICE_NAME);
    let service = unsafe {
        OpenServiceW(
            scm,
            PCWSTR(name.as_ptr()),
            SERVICE_STOP | SERVICE_QUERY_STATUS,
        )
    };
    let service = match service {
        Ok(h) => h,
        Err(e) => {
            let _ = unsafe { windows::Win32::System::Services::CloseServiceHandle(scm) };
            return Err(crate::tfmt!("打开服务失败：{e}", "Failed to open service: {e}"));
        }
    };

    if let Ok(s) = query_status(service) {
        if s.dwCurrentState == SERVICE_STOPPED {
            let _ = unsafe { windows::Win32::System::Services::CloseServiceHandle(service) };
            let _ = unsafe { windows::Win32::System::Services::CloseServiceHandle(scm) };
            return Ok(());
        }
    }

    let mut status = SERVICE_STATUS::default();
    let result = unsafe { ControlService(service, SERVICE_CONTROL_STOP, &mut status) };
    if let Err(e) = result {
        let _ = unsafe { windows::Win32::System::Services::CloseServiceHandle(service) };
        let _ = unsafe { windows::Win32::System::Services::CloseServiceHandle(scm) };
        // 已经停着就不算失败
        return Err(crate::tfmt!("停止服务失败：{e}", "Failed to stop service: {e}"));
    }

    for _ in 0..100 {
        match query_status(service) {
            Ok(s) if s.dwCurrentState == SERVICE_STOPPED => break,
            Ok(_) => std::thread::sleep(Duration::from_millis(100)),
            Err(_) => break,
        }
    }
    let _ = unsafe { windows::Win32::System::Services::CloseServiceHandle(service) };
    let _ = unsafe { windows::Win32::System::Services::CloseServiceHandle(scm) };
    Ok(())
}

pub fn query() -> Result<Option<String>, String> {
    let scm = open_scm(SC_MANAGER_CONNECT)?;
    let name = wide(SERVICE_NAME);
    let service = unsafe { OpenServiceW(scm, PCWSTR(name.as_ptr()), SERVICE_QUERY_STATUS) };
    let result = match service {
        Ok(h) => {
            let r = query_status(h).map(|s| Some(state_label(s.dwCurrentState)));
            let _ = unsafe { windows::Win32::System::Services::CloseServiceHandle(h) };
            r
        }
        Err(_) => Ok(None),
    };
    let _ = unsafe { windows::Win32::System::Services::CloseServiceHandle(scm) };
    result
}

fn query_status(
    service: windows::Win32::System::Services::SC_HANDLE,
) -> Result<SERVICE_STATUS_PROCESS, String> {
    let mut status = SERVICE_STATUS_PROCESS::default();
    let mut needed = 0u32;
    let buf = unsafe {
        std::slice::from_raw_parts_mut(
            &mut status as *mut SERVICE_STATUS_PROCESS as *mut u8,
            size_of::<SERVICE_STATUS_PROCESS>(),
        )
    };
    unsafe { QueryServiceStatusEx(service, SC_STATUS_PROCESS_INFO, Some(buf), &mut needed) }
        .map_err(|e| crate::tfmt!("查询服务状态失败：{e}", "Failed to query service status: {e}"))?;
    Ok(status)
}

fn state_label(state: SERVICE_STATUS_CURRENT_STATE) -> String {
    if state == SERVICE_RUNNING {
        tr("运行中", "Running").into()
    } else if state == SERVICE_STOPPED {
        tr("已停止", "Stopped").into()
    } else if state == SERVICE_START_PENDING {
        tr("正在启动", "Starting").into()
    } else if state == SERVICE_STOP_PENDING {
        tr("正在停止", "Stopping").into()
    } else {
        crate::tfmt!("状态 {}", "State {}", state.0)
    }
}

fn open_scm(access: u32) -> Result<windows::Win32::System::Services::SC_HANDLE, String> {
    unsafe { OpenSCManagerW(PCWSTR::null(), PCWSTR::null(), access) }
        .map_err(|e| crate::tfmt!("打开服务管理器失败：{e}", "Failed to open service manager: {e}"))
}

/// 前台调试：直接跑管道服务，不经过 SCM。需要管理员。
pub fn run_console() -> Result<(), String> {
    STOP.store(false, Ordering::SeqCst);
    run_server();
    Ok(())
}

/// 便携（绿色）模式：GUI 通过 UAC 拉起本进程后只服务这一个界面，界面退出即退出；
/// 不注册服务、不留后台进程、不写任何安装痕迹。
/// `parent_pid` 是拉起它的 GUI 进程号：GUI 先退出时本进程跟着退出，避免隐藏的提权进程变孤儿。
pub fn run_portable(parent_pid: Option<u32>) -> Result<(), String> {
    STOP.store(false, Ordering::SeqCst);
    if let Some(pid) = parent_pid {
        watch_parent(pid);
    }
    let mut backend = WindowsBackend::new();
    match create_pipe() {
        Ok(pipe) => {
            let connected = match unsafe { ConnectNamedPipe(pipe, None) } {
                Ok(()) => true,
                Err(e) => (e.code().0 as u32 & 0xFFFF) == ERROR_PIPE_CONNECTED.0,
            };
            if connected {
                serve_client(pipe, &mut backend);
                let _ = unsafe { DisconnectNamedPipe(pipe) };
            }
            let _ = unsafe { CloseHandle(pipe) };
        }
        Err(e) => eprintln!("{e}"),
    }
    let _ = backend.release();
    Ok(())
}

/// 监听父进程（GUI）句柄：它一退出就结束本进程，实现「关掉界面即全部退出」。
fn watch_parent(pid: u32) {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{
        OpenProcess, WaitForSingleObject, INFINITE, PROCESS_SYNCHRONIZE,
    };
    std::thread::spawn(move || unsafe {
        if let Ok(handle) = OpenProcess(PROCESS_SYNCHRONIZE, false, pid) {
            WaitForSingleObject(handle, INFINITE);
            let _ = CloseHandle(handle);
            std::process::exit(0);
        }
    });
}

/// 普通用户执行 install/uninstall 等命令时，用 UAC 重新拉起自己。
/// 返回 true = 已经拉起新进程，调用方应退出。
pub fn ensure_admin_and_rerun(args: &[String]) -> bool {
    if crate::platform::windows::is_privileged() {
        return false;
    }
    let Ok(exe) = std::env::current_exe() else {
        return false;
    };
    let mut exe_w: Vec<u16> = exe.as_os_str().encode_wide().collect();
    exe_w.push(0);
    let params = args
        .iter()
        .map(|a| format!("\"{a}\""))
        .collect::<Vec<_>>()
        .join(" ");
    let mut params_w: Vec<u16> = params.encode_utf16().collect();
    params_w.push(0);
    let h = unsafe {
        ShellExecuteW(
            None,
            w!("runas"),
            PCWSTR(exe_w.as_ptr()),
            PCWSTR(params_w.as_ptr()),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    (h.0 as isize) > 32
}

use std::os::windows::ffi::OsStrExt;

/// 统一二进制的服务管理 CLI 入口。GUI 与服务共用一个 exe：SCM 以
/// `"Skynet-Firewall.exe" run` 注册服务，普通用户双击（无子命令）则进 GUI。
///
/// 返回进程退出码：0 成功 / 1 失败 / 2 用法错误。
pub fn cli_main() -> i32 {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let sub = args.first().map(String::as_str);

    let admin_cmd = matches!(
        sub,
        Some("install") | Some("upgrade") | Some("uninstall") | Some("start") | Some("stop")
    );
    if admin_cmd && ensure_admin_and_rerun(&args) {
        return 0;
    }

    let result = match sub {
        Some("run") => {
            install_panic_logger();
            run_dispatcher().map(|()| tr("服务已退出", "Service exited").to_string())
        }
        Some("install") => install().map(|()| tr("服务已安装并启动", "Service installed and started").to_string()),
        Some("upgrade") => (|| {
            let _ = stop();
            let _ = uninstall();
            install()?;
            Ok(tr("服务已升级并启动", "Service upgraded and started").to_string())
        })(),
        Some("uninstall") => uninstall().map(|()| tr("服务已卸载（rules 与账本保留）", "Service uninstalled (rules and ledger kept)").to_string()),
        Some("start") => start().map(|()| tr("服务已启动", "Service started").to_string()),
        Some("stop") => stop().map(|()| tr("服务已停止", "Service stopped").to_string()),
        Some("query") => match query() {
            Ok(Some(state)) => Ok(crate::tfmt!("服务状态：{state}", "Service state: {state}")),
            Ok(None) => Ok(tr("服务未安装", "Service not installed").to_string()),
            Err(e) => Err(e),
        },
        Some("console") => {
            install_panic_logger();
            println!("{}", crate::tfmt!("前台运行管道服务，Ctrl+C 结束", "Running pipe service in foreground; press Ctrl+C to stop"));
            run_console().map(|()| tr("服务已退出", "Service exited").to_string())
        }
        Some("portable") => {
            install_panic_logger();
            let parent = args.get(1).and_then(|s| s.parse::<u32>().ok());
            run_portable(parent).map(|()| tr("便携服务已退出", "Portable service exited").to_string())
        }
        Some("--once") => once(),
        Some("--release") => crate::firewall::release_all().map(|()| {
            tr("WFP 动态会话在进程退出时已自动摘除过滤器；用户意图仍保留在 rules.json", "The WFP dynamic session removed all filters on exit; user intent stays in rules.json").to_string()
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
            crate::firewall::selftest(&exe)
                .map(|()| crate::tfmt!("WFP 自检通过：{exe} 的四条过滤器已建立并立即撤销", "WFP self-test passed: 4 filters for {exe} created and removed"))
        }
        _ => {
            eprintln!(
                "用法：Skynet-Firewall install|upgrade|uninstall|start|stop|query|run|console|portable\n\\
                 \x20     Skynet-Firewall --once | --release | --wfp-selftest [exe]"
            );
            return 2;
        }
    };

    match result {
        Ok(msg) => {
            println!("{msg}");
            0
        }
        Err(e) => {
            eprintln!("失败：{e}");
            1
        }
    }
}

/// 打印一份快照就退出（不碰 WFP），供命令行核对。
fn once() -> Result<String, String> {
    let mut be = WindowsBackend::new_observer();
    let mut snap = be.snapshot(0);
    snap.ts = now_unix();
    if let Some(note) = be.take_note() {
        snap.notice = Some(note);
    }
    let (sensors, devices) = crate::sensors::collect(&snap);
    snap.sensors = sensors;
    snap.sensor_devices = devices;
    serde_json::to_string_pretty(&snap).map_err(|e| e.to_string())
}
