//! 按应用阻断（Windows Filtering Platform）。
//!
//! 每个被拦截的应用加四条 WFP 过滤器：
//! - `ALE_AUTH_CONNECT_V4` / `V6`：出站连接授权时 block；
//! - `ALE_AUTH_RECV_ACCEPT_V4` / `V6`：入站连接授权时 block。
//!
//! 条件只有两个：
//! - `ALE_APP_ID` = `FwpmGetAppIdFromFileName0(exe)`，即按进程路径匹配；
//! - `FLAGS` 不含 `FWP_CONDITION_FLAG_IS_LOOPBACK`，避免把本机回环流量断掉。
//!
//! 会话是 **dynamic** 的（`FWPM_SESSION_FLAG_DYNAMIC`）：helper 一退出，
//! 内核自动删掉本次会话加的过滤器，不会在系统里留下幽灵规则。用户意图仍写
//! `rules.json`，下次 helper 启动时重新加。
//!
//! 为什么不保留 0.1 的 netsh 方案：`program=` 规则只能整程序，且规则会一直
//! 留在 Windows 防火墙里；WFP 能做 app-id + 条件组合，生命周期也更干净。
//!
//! 仍然存在的边界：
//! - 按 exe 路径匹配，不区分用户；同一 exe 的所有实例一起断；
//! - WFP 只拦新连接，已建立的连接用 `SetTcpEntry` 单独断（仅 IPv4）；
//! - WFP 不提供按过滤器的计数器。

use crate::model::Conn;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use windows::core::{GUID, PCWSTR, PWSTR};
use windows::Wdk::NetworkManagement::WindowsFilteringPlatform as wfpk;
use windows::Win32::Foundation::{HANDLE, NTSTATUS, STATUS_FWP_ALREADY_EXISTS};
use windows::Win32::NetworkManagement::WindowsFilteringPlatform as wfp;
use windows::Win32::System::Rpc::RPC_C_AUTHN_WINNT;

const PROVIDER_KEY: GUID = GUID::from_u128(0x4b1e9d2a_7c3f_4e58_9a6b_1c2d3e4f5a60);
const SUBLAYER_KEY: GUID = GUID::from_u128(0x4b1e9d2a_7c3f_4e58_9a6b_1c2d3e4f5a61);

pub fn data_dir() -> PathBuf {
    std::env::var_os("ProgramData")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\ProgramData"))
        .join("SkynetFirewall")
}

pub fn rules_file() -> PathBuf {
    data_dir().join("rules.json")
}

fn pid_file() -> PathBuf {
    data_dir().join("service.pid")
}

/// 应用键 → exe 路径。键的格式是 `exe#0`，Windows 版 uid 恒为 0。
pub fn exe_from_key(key: &str) -> Option<&str> {
    key.rsplit_once('#').map(|(exe, _)| exe).or(Some(key))
}

fn absolute_exe(exe: &str) -> bool {
    exe.len() >= 3
        && exe.as_bytes()[1] == b':'
        && (exe.as_bytes()[2] == b'\\' || exe.as_bytes()[2] == b'/')
}

fn nt_ok(status: NTSTATUS) -> bool {
    status.0 >= 0
}

fn nt_err(what: &str, status: NTSTATUS) -> String {
    format!("{what}失败（WFP 0x{:08X}）", status.0 as u32)
}

fn win32_err(what: &str, code: u32) -> String {
    format!("{what}失败（Win32 {code}）")
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// 四条过滤器对应的层。顺序固定，便于日志和测试。
fn layers() -> [GUID; 4] {
    [
        wfp::FWPM_LAYER_ALE_AUTH_CONNECT_V4,
        wfp::FWPM_LAYER_ALE_AUTH_CONNECT_V6,
        wfp::FWPM_LAYER_ALE_AUTH_RECV_ACCEPT_V4,
        wfp::FWPM_LAYER_ALE_AUTH_RECV_ACCEPT_V6,
    ]
}

fn layer_name(layer: &GUID) -> &'static str {
    if *layer == wfp::FWPM_LAYER_ALE_AUTH_CONNECT_V4 {
        "connect-v4"
    } else if *layer == wfp::FWPM_LAYER_ALE_AUTH_CONNECT_V6 {
        "connect-v6"
    } else if *layer == wfp::FWPM_LAYER_ALE_AUTH_RECV_ACCEPT_V4 {
        "recv-v4"
    } else {
        "recv-v6"
    }
}

fn process_alive(pid: u32) -> bool {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
    if pid == 0 {
        return false;
    }
    match unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) } {
        Ok(h) => {
            let _ = unsafe { CloseHandle(h) };
            true
        }
        Err(_) => false,
    }
}

/// 拦截规则的持久化与执行。
pub struct Guard {
    /// 用户意图（`exe#0`）。关掉界面也不清，下次启动重新生效。
    rules: BTreeSet<String>,
    /// WFP 引擎句柄。None = 没提权 / 打开失败 / 已 release。
    engine: Option<HANDLE>,
    /// 当前会话里每个应用挂着的过滤器 id。
    applied: BTreeMap<String, Vec<u64>>,
    /// 启动阶段的问题（没提权、规则恢复失败），由服务塞进第一帧 notice。
    startup_note: Option<String>,
}

impl Guard {
    /// 只观测、不碰 WFP 的实例（`fwservice --once` 用）。
    pub fn observer() -> Self {
        Self {
            rules: BTreeSet::new(),
            engine: None,
            applied: BTreeMap::new(),
            startup_note: None,
        }
    }

    pub fn new() -> Self {
        // 没提权就不要碰 ProgramData：否则会把证据目录建在用户可改的位置。
        if !crate::platform::windows::is_privileged() {
            return Self {
                rules: read_rules(),
                engine: None,
                applied: BTreeMap::new(),
                startup_note: Some("未以管理员运行，已保存的拦截规则不会生效".to_string()),
            };
        }

        let _ = std::fs::create_dir_all(data_dir());
        let note = match claim_pid_file() {
            Ok(true) => None,
            Ok(false) => {
                // 另一个 helper 正在用它的 dynamic 会话；别接管。
                return Self {
                    rules: read_rules(),
                    engine: None,
                    applied: BTreeMap::new(),
                    startup_note: Some("已有一个服务实例在运行，本次不接管防火墙".to_string()),
                };
            }
            Err(e) => Some(format!("写 service.pid 失败：{e}")),
        };

        let rules = read_rules();
        let mut g = Self {
            rules,
            engine: None,
            applied: BTreeMap::new(),
            startup_note: note,
        };

        match g.open_engine() {
            Ok(()) => {
                if !g.rules.is_empty() {
                    let keys: Vec<String> = g.rules.clone().into_iter().collect();
                    for key in keys {
                        if let Err(e) = g.add_app(&key) {
                            // 一个应用卸了/路径失效不该让其余规则也起不来。
                            if g.startup_note.is_none() {
                                g.startup_note = Some(format!("恢复拦截规则失败：{e}"));
                            }
                        }
                    }
                }
            }
            Err(e) => {
                g.startup_note = Some(format!("WFP 初始化失败：{e}"));
            }
        }
        g
    }

    pub fn take_note(&mut self) -> Option<String> {
        self.startup_note.take()
    }

    pub fn rule_keys(&self) -> Vec<String> {
        self.rules.iter().cloned().collect()
    }

    pub fn rule_count(&self) -> usize {
        self.rules.len()
    }

    pub fn is_blocked(&self, key: &str) -> bool {
        self.rules.contains(key)
    }

    /// 添加意图并立刻落到 WFP。失败时意图仍保留（下次启动继续尝试）。
    pub fn block(&mut self, key: &str, _pids: &[i32]) -> Result<(), String> {
        if !crate::platform::windows::is_privileged() {
            return Err("需要管理员权限才能改 WFP".to_string());
        }
        if !exe_from_key(key).map(absolute_exe).unwrap_or(false) {
            return Err("拿不到该应用的可执行文件全路径，无法按程序拦截".to_string());
        }

        self.rules.insert(key.to_string());
        self.save_rules();

        if self.engine.is_none() {
            // 引擎还没起来（启动时失败/被 release）：重开并恢复全部意图。
            self.open_engine()?;
            self.apply_all();
            self.applied
                .contains_key(key)
                .then_some(())
                .ok_or_else(|| "过滤器没有挂上（应用路径可能不可用）".to_string())
        } else {
            self.add_app(key)
        }
    }

    pub fn unblock(&mut self, key: &str) -> Result<(), String> {
        if !crate::platform::windows::is_privileged() {
            return Err("需要管理员权限才能改 WFP".to_string());
        }
        self.rules.remove(key);
        self.save_rules();
        self.remove_app(key);
        Ok(())
    }

    /// 关掉 dynamic 会话，内核自动摘掉本次加的所有过滤器；用户意图保留。
    pub fn release(&mut self) -> Result<(), String> {
        self.close_engine();
        Ok(())
    }

    /// 进程重启、引擎被外部关闭时补挂。每帧调用成本很低（只查内存）。
    pub fn enforce(&mut self, key: &str) {
        if !self.rules.contains(key) {
            return;
        }
        if self.engine.is_none() {
            if crate::platform::windows::is_privileged() && self.open_engine().is_ok() {
                self.apply_all();
            }
            return;
        }
        if !self.applied.contains_key(key) {
            let _ = self.add_app(key);
        }
    }

    pub fn counters(&self) -> (u64, u64) {
        (0, 0)
    }

    fn open_engine(&mut self) -> Result<(), String> {
        self.close_engine();

        let session = wfp::FWPM_SESSION0 {
            flags: wfp::FWPM_SESSION_FLAG_DYNAMIC,
            ..Default::default()
        };
        let mut engine = HANDLE::default();
        let status = unsafe {
            wfpk::FwpmEngineOpen0(
                PCWSTR(std::ptr::null()),
                RPC_C_AUTHN_WINNT,
                None,
                Some(&session),
                &mut engine,
            )
        };
        if !nt_ok(status) {
            return Err(nt_err("打开 WFP 引擎", status));
        }

        let mut provider_name = wide("Skynet Firewall");
        let mut provider_desc = wide("Skynet Firewall per-app filters");
        let provider = wfp::FWPM_PROVIDER0 {
            providerKey: PROVIDER_KEY,
            displayData: wfp::FWPM_DISPLAY_DATA0 {
                name: PWSTR(provider_name.as_mut_ptr()),
                description: PWSTR(provider_desc.as_mut_ptr()),
            },
            flags: 0,
            providerData: wfp::FWP_BYTE_BLOB::default(),
            serviceName: PWSTR(std::ptr::null_mut()),
        };
        let status = unsafe { wfpk::FwpmProviderAdd0(engine, &provider, None) };
        if !nt_ok(status) && status != STATUS_FWP_ALREADY_EXISTS {
            let _ = unsafe { wfpk::FwpmEngineClose0(engine) };
            return Err(nt_err("注册 WFP provider", status));
        }

        let mut sub_name = wide("Skynet Firewall");
        let mut sub_desc = wide("Per-application block filters");
        let mut provider_key = PROVIDER_KEY;
        let sublayer = wfp::FWPM_SUBLAYER0 {
            subLayerKey: SUBLAYER_KEY,
            displayData: wfp::FWPM_DISPLAY_DATA0 {
                name: PWSTR(sub_name.as_mut_ptr()),
                description: PWSTR(sub_desc.as_mut_ptr()),
            },
            providerKey: &mut provider_key,
            weight: u16::MAX,
            ..Default::default()
        };
        let status = unsafe { wfpk::FwpmSubLayerAdd0(engine, &sublayer, None) };
        if !nt_ok(status) && status != STATUS_FWP_ALREADY_EXISTS {
            let _ = unsafe { wfpk::FwpmEngineClose0(engine) };
            return Err(nt_err("注册 WFP sublayer", status));
        }

        self.engine = Some(engine);
        self.applied.clear();
        Ok(())
    }

    fn close_engine(&mut self) {
        if let Some(engine) = self.engine.take() {
            let _ = unsafe { wfpk::FwpmEngineClose0(engine) };
        }
        self.applied.clear();
    }

    fn apply_all(&mut self) {
        let keys: Vec<String> = self.rules.clone().into_iter().collect();
        for key in keys {
            if let Err(e) = self.add_app(&key) {
                if self.startup_note.is_none() {
                    self.startup_note = Some(format!("恢复拦截规则失败：{e}"));
                }
            }
        }
    }

    fn add_app(&mut self, key: &str) -> Result<(), String> {
        let Some(engine) = self.engine else {
            return Err("WFP 引擎未启动".to_string());
        };
        let exe = exe_from_key(key)
            .filter(|e| absolute_exe(e))
            .ok_or_else(|| "拿不到可执行文件全路径".to_string())?;

        // 同一个应用重复拦截：先把旧过滤器删掉，避免 id 泄漏。
        self.remove_app(key);

        let mut path = wide(exe);
        let mut blob: *mut wfp::FWP_BYTE_BLOB = std::ptr::null_mut();
        let code = unsafe { wfp::FwpmGetAppIdFromFileName0(PCWSTR(path.as_mut_ptr()), &mut blob) };
        if code != 0 || blob.is_null() {
            return Err(win32_err("生成 app-id", code));
        }

        let begin = unsafe { wfpk::FwpmTransactionBegin0(engine, 0) };
        if !nt_ok(begin) {
            free_blob(blob);
            return Err(nt_err("开始 WFP 事务", begin));
        }

        let mut ids = Vec::new();
        for layer in layers() {
            match add_filter(engine, &layer, blob, key) {
                Ok(id) => ids.push(id),
                Err(e) => {
                    let _ = unsafe { wfpk::FwpmTransactionAbort0(engine) };
                    free_blob(blob);
                    return Err(e);
                }
            }
        }

        let commit = unsafe { wfpk::FwpmTransactionCommit0(engine) };
        free_blob(blob);
        if !nt_ok(commit) {
            let _ = unsafe { wfpk::FwpmTransactionAbort0(engine) };
            return Err(nt_err("提交 WFP 事务", commit));
        }

        self.applied.insert(key.to_string(), ids);
        Ok(())
    }

    fn remove_app(&mut self, key: &str) {
        let Some(ids) = self.applied.remove(key) else {
            return;
        };
        if let Some(engine) = self.engine {
            for id in ids {
                let _ = unsafe { wfpk::FwpmFilterDeleteById0(engine, id) };
            }
        }
    }

    fn save_rules(&self) {
        let doc = serde_json::json!({
            "version": 1,
            "rules": self.rules.iter().collect::<Vec<_>>(),
            "security_level": "low",
        });
        let _ = std::fs::write(
            rules_file(),
            serde_json::to_string_pretty(&doc).unwrap_or_default(),
        );
    }
}

impl Default for Guard {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        // dynamic session：关句柄即摘掉本次加的所有过滤器。
        self.close_engine();
        release_pid_file();
    }
}

fn add_filter(
    engine: HANDLE,
    layer: &GUID,
    blob: *mut wfp::FWP_BYTE_BLOB,
    key: &str,
) -> Result<u64, String> {
    let mut conditions = [
        wfp::FWPM_FILTER_CONDITION0 {
            fieldKey: wfp::FWPM_CONDITION_ALE_APP_ID,
            matchType: wfp::FWP_MATCH_EQUAL,
            conditionValue: wfp::FWP_CONDITION_VALUE0 {
                r#type: wfp::FWP_BYTE_BLOB_TYPE,
                Anonymous: wfp::FWP_CONDITION_VALUE0_0 { byteBlob: blob },
            },
        },
        wfp::FWPM_FILTER_CONDITION0 {
            fieldKey: wfp::FWPM_CONDITION_FLAGS,
            // 「不包含 loopback 标记」→ 只挡真实网络流量。
            matchType: wfp::FWP_MATCH_FLAGS_NONE_SET,
            conditionValue: wfp::FWP_CONDITION_VALUE0 {
                r#type: wfp::FWP_UINT32,
                Anonymous: wfp::FWP_CONDITION_VALUE0_0 {
                    uint32: wfp::FWP_CONDITION_FLAG_IS_LOOPBACK,
                },
            },
        },
    ];

    let mut name = wide(&format!("SkynetFirewall-{}-{}", key, layer_name(layer)));
    let mut desc = wide("Skynet Firewall per-app block");
    let mut filter = wfp::FWPM_FILTER0 {
        displayData: wfp::FWPM_DISPLAY_DATA0 {
            name: PWSTR(name.as_mut_ptr()),
            description: PWSTR(desc.as_mut_ptr()),
        },
        layerKey: *layer,
        subLayerKey: SUBLAYER_KEY,
        weight: wfp::FWP_VALUE0 {
            r#type: wfp::FWP_EMPTY,
            Anonymous: Default::default(),
        },
        numFilterConditions: conditions.len() as u32,
        filterCondition: conditions.as_mut_ptr(),
        action: wfp::FWPM_ACTION0 {
            r#type: wfp::FWP_ACTION_BLOCK,
            Anonymous: wfp::FWPM_ACTION0_0 {
                calloutKey: GUID::from_u128(0),
            },
        },
        ..Default::default()
    };

    // 显式把临时缓冲区的生命周期拉到调用之后（阅读时别误以为可以提前释放）。
    let name_ptr = name.as_mut_ptr();
    let desc_ptr = desc.as_mut_ptr();
    filter.displayData.name = PWSTR(name_ptr);
    filter.displayData.description = PWSTR(desc_ptr);

    let mut id = 0u64;
    let status = unsafe { wfpk::FwpmFilterAdd0(engine, &filter, None, Some(&mut id)) };
    if !nt_ok(status) {
        return Err(nt_err("添加 WFP 过滤器", status));
    }
    Ok(id)
}

fn free_blob(blob: *mut wfp::FWP_BYTE_BLOB) {
    let mut raw = blob as *mut core::ffi::c_void;
    unsafe { wfpk::FwpmFreeMemory0(&mut raw) };
}

fn read_rules() -> BTreeSet<String> {
    let Ok(text) = std::fs::read_to_string(rules_file()) else {
        return BTreeSet::new();
    };
    let Ok(doc) = serde_json::from_str::<serde_json::Value>(&text) else {
        return BTreeSet::new();
    };
    doc.get("rules")
        .and_then(|v| serde_json::from_value::<Vec<String>>(v.clone()).ok())
        .unwrap_or_default()
        .into_iter()
        .collect()
}

fn claim_pid_file() -> Result<bool, String> {
    let path = pid_file();
    if let Ok(text) = std::fs::read_to_string(&path) {
        if let Ok(pid) = text.trim().parse::<u32>() {
            if pid != std::process::id() && process_alive(pid) {
                // PID 会复用：盘上的旧 pid 可能已经被一个无关进程占用。
                // 单 exe 后服务进程名是 Skynet-Firewall.exe；旧版是 fwservice.exe，两个都认。
                let is_helper = crate::platform::windows::process_exe(pid)
                    .map(|p| {
                        let name = p
                            .rsplit(['\\', '/'])
                            .next()
                            .unwrap_or("")
                            .to_ascii_lowercase();
                        name == "fwservice.exe" || name == "skynet-firewall.exe"
                    })
                    .unwrap_or(false);
                if is_helper {
                    return Ok(false);
                }
            }
        }
    }
    std::fs::write(&path, std::process::id().to_string()).map_err(|e| e.to_string())?;
    Ok(true)
}

pub fn release_pid_file() {
    let path = pid_file();
    let mine = std::process::id().to_string();
    if std::fs::read_to_string(&path)
        .map(|t| t.trim() == mine)
        .unwrap_or(false)
    {
        let _ = std::fs::remove_file(path);
    }
}

/// 运维入口：`fwservice --release`。
///
/// WFP 是 dynamic 会话，进程退出时过滤器已经由内核摘掉；这里只做 pid 文件清理。
pub fn release_all() -> Result<(), String> {
    release_pid_file();
    Ok(())
}

/// 运维自检：在 dynamic 会话里给一个真实 exe 挂上四条过滤器，立刻关闭会话。
/// 不写 rules.json，不影响用户设置。
pub fn selftest(exe: &str) -> Result<(), String> {
    if !crate::platform::windows::is_privileged() {
        return Err("需要管理员权限".to_string());
    }
    if !absolute_exe(exe) {
        return Err(format!("不是绝对路径：{exe}"));
    }
    let mut g = Guard::observer();
    g.open_engine()?;
    let key = format!("{exe}#0");
    let result = g.add_app(&key);
    g.close_engine();
    result
}

/// 断掉已经建立的 IPv4 TCP 连接。WFP 只管新连接，这一步不能省。
pub fn kill_established(conns: &[Conn]) {
    use std::net::Ipv4Addr;
    use windows::Win32::NetworkManagement::IpHelper::{
        SetTcpEntry, MIB_TCPROW_LH, MIB_TCPROW_LH_0, MIB_TCP_STATE_DELETE_TCB,
    };

    for c in conns {
        if c.proto != "tcp" || c.listen {
            continue;
        }
        let Ok(local) = c.local_addr.parse::<Ipv4Addr>() else {
            continue;
        };
        let Some((remote, port)) = c.peer.rsplit_once(':') else {
            continue;
        };
        let Ok(remote) = remote.parse::<Ipv4Addr>() else {
            continue;
        };
        let Ok(port) = port.parse::<u16>() else {
            continue;
        };
        if c.local_port == 0 || port == 0 {
            continue;
        }
        let row = MIB_TCPROW_LH {
            Anonymous: MIB_TCPROW_LH_0 {
                dwState: MIB_TCP_STATE_DELETE_TCB.0 as u32,
            },
            dwLocalAddr: u32::from_ne_bytes(local.octets()),
            dwLocalPort: (c.local_port as u32).to_be(),
            dwRemoteAddr: u32::from_ne_bytes(remote.octets()),
            dwRemotePort: (port as u32).to_be(),
        };
        let _ = unsafe { SetTcpEntry(&row) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_parsing_keeps_windows_paths() {
        let key = r"C:\Program Files\App\app.exe#0";
        assert_eq!(exe_from_key(key), Some(r"C:\Program Files\App\app.exe"));
    }

    #[test]
    fn only_absolute_windows_paths_can_be_blocked() {
        assert!(absolute_exe(r"C:\App\a.exe"));
        assert!(absolute_exe(r"D:/App/a.exe"));
        assert!(!absolute_exe("MsMpEng.exe"));
        assert!(!absolute_exe(r"App\a.exe"));
    }

    #[test]
    fn all_four_ale_layers_are_covered() {
        let l = layers();
        assert_eq!(l.len(), 4);
        assert_eq!(l[0], wfp::FWPM_LAYER_ALE_AUTH_CONNECT_V4);
        assert_eq!(l[1], wfp::FWPM_LAYER_ALE_AUTH_CONNECT_V6);
        assert_eq!(l[2], wfp::FWPM_LAYER_ALE_AUTH_RECV_ACCEPT_V4);
        assert_eq!(l[3], wfp::FWPM_LAYER_ALE_AUTH_RECV_ACCEPT_V6);
    }
}
