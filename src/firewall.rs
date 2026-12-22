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

use crate::i18n::tr;
use crate::model::{Conn, RuleState};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::time::{Duration, Instant};
use windows::core::{GUID, PCWSTR, PWSTR};
use windows::Wdk::NetworkManagement::WindowsFilteringPlatform as wfpk;
use windows::Win32::Foundation::{
    HANDLE, NTSTATUS, STATUS_FWP_ALREADY_EXISTS, STATUS_FWP_FILTER_NOT_FOUND,
};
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
    crate::tfmt!("{what}失败（WFP 0x{:08X}）", "{what} failed (WFP 0x{:08X})", status.0 as u32)
}

fn win32_err(what: &str, code: u32) -> String {
    crate::tfmt!("{what}失败（Win32 {code}）", "{what} failed (Win32 {code})")
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// 把路径展开成长文件名形式（去掉 8.3 短名）。
///
/// WFP 的 `ALE_APP_ID` 由内核按进程映像的全路径生成；用带 8.3 短名的路径
/// （例如 `C:\Users\SKYNET~1.CLU\AppData\Local\Temp\...`）算出来的 app-id 与真实连接
/// 的 app-id 对不上，过滤器能挂上（界面显示已生效）却匹配不到任何连接。
/// 所以 `FwpmGetAppIdFromFileName0` 之前先把路径换成长名。
fn long_path(exe: &str) -> String {
    #[cfg(windows)]
    {
        use windows::core::PCWSTR;
        use windows::Win32::Storage::FileSystem::GetLongPathNameW;
        let src = wide(exe);
        let mut buf = vec![0u16; 32768];
        let n = unsafe { GetLongPathNameW(PCWSTR(src.as_ptr()), Some(&mut buf[..])) };
        if n > 0 && (n as usize) < buf.len() {
            if let Ok(s) = String::from_utf16(&buf[..n as usize]) {
                return s;
            }
        }
    }
    exe.to_string()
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
    rule_errors: BTreeMap<String, String>,
    engine_error: Option<String>,
    load_error: Option<String>,
    owns_pid_file: bool,
    last_restore: Option<Instant>,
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
            rule_errors: BTreeMap::new(),
            engine_error: None,
            load_error: None,
            owns_pid_file: false,
            last_restore: None,
            startup_note: None,
        }
    }

    pub fn new() -> Self {
        let mut g = Self::observer();
        // 未提权时只读；已存在服务时不接管，也不在后续快照中尝试接管。
        let claim = if crate::platform::windows::is_privileged() {
            std::fs::create_dir_all(data_dir())
                .map_err(|e| crate::tfmt!("创建规则目录失败：{e}", "Failed to create rules directory: {e}"))
                .and_then(|()| claim_pid_file().map_err(|e| crate::tfmt!("写 service.pid 失败：{e}", "Failed to write service.pid: {e}")))
                .and_then(|claimed| {
                    claimed
                        .then_some(())
                        .ok_or_else(|| tr("已有一个服务实例在运行，本次不接管防火墙", "Another service instance is running; not taking over the firewall").to_string())
                })
        } else {
            Err(tr("未以管理员运行，已保存的拦截规则不会在本会话生效", "Not running as administrator; saved block rules will not take effect in this session").to_string())
        };
        g.load_intent(&rules_file());
        g.owns_pid_file = claim.is_ok();
        g.last_restore = Some(Instant::now());
        match claim.and_then(|()| g.open_engine()) {
            Ok(()) => g.apply_all(),
            Err(e) => g.engine_error = Some(e),
        }
        let notes: Vec<_> = g
            .load_error
            .iter()
            .chain(g.engine_error.iter())
            .chain(g.startup_note.iter())
            .cloned()
            .collect();
        g.startup_note = (!notes.is_empty()).then(|| notes.join("；"));
        g
    }

    pub fn take_note(&mut self) -> Option<String> {
        self.startup_note.take()
    }

    pub fn rule_keys(&self) -> Vec<String> {
        self.rules
            .iter()
            .chain(self.applied.keys())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .cloned()
            .collect()
    }

    pub fn rule_count(&self) -> usize {
        self.rules.len()
    }

    pub fn is_blocked(&self, key: &str) -> bool {
        self.applied
            .get(key)
            .is_some_and(|ids| ids.len() == layers().len())
    }

    pub fn rule_state(&self, key: &str) -> RuleState {
        let desired = self.rules.contains(key);
        RuleState {
            desired,
            effective: self.is_blocked(key),
            error: self.rule_errors.get(key).cloned().or_else(|| {
                if desired && self.engine.is_none() {
                    self.engine_error.clone()
                } else {
                    None
                }
            }),
        }
    }

    pub fn load_error(&self) -> Option<String> {
        self.load_error.clone()
    }

    fn load_intent(&mut self, path: &std::path::Path) {
        match read_rules_at(path) {
            Ok(rules) => self.rules = rules,
            Err(e) => self.load_error = Some(e),
        }
    }

    fn check_editable(&self) -> Result<(), String> {
        if !self.owns_pid_file {
            return Err(self
                .engine_error
                .clone()
                .unwrap_or_else(|| tr("本会话未接管防火墙", "This session does not own the firewall").to_string()));
        }
        Ok(())
    }

    /// 添加意图并立刻落到 WFP。失败时意图仍保留（下次启动继续尝试）。
    pub fn block(&mut self, key: &str, _pids: &[i32]) -> Result<(), String> {
        self.check_editable()?;
        if !exe_from_key(key).map(absolute_exe).unwrap_or(false) {
            return Err(tr("拿不到该应用的可执行文件全路径，无法按程序拦截", "Cannot get the full executable path; per-program blocking unavailable").to_string());
        }

        self.change_intent(&rules_file(), key, true)?;
        self.last_restore = Some(Instant::now());

        if self.engine.is_none() {
            // 引擎还没起来（启动时失败/被 release）：重开并恢复全部意图。
            if let Err(e) = self.open_engine() {
                self.engine_error = Some(e.clone());
                return Err(e);
            }
            self.engine_error = None;
            self.apply_all();
            self.applied.contains_key(key).then_some(()).ok_or_else(|| {
                self.rule_errors
                    .get(key)
                    .cloned()
                    .unwrap_or_else(|| tr("过滤器未挂上", "Filters were not installed").to_string())
            })
        } else {
            self.add_app(key)
        }
    }

    pub fn unblock(&mut self, key: &str) -> Result<(), String> {
        self.check_editable()?;
        self.change_intent(&rules_file(), key, false)?;
        self.remove_app(key)
    }

    /// 关掉 dynamic 会话，内核自动摘掉本次加的所有过滤器；用户意图保留。
    pub fn release(&mut self) -> Result<(), String> {
        self.close_engine()
    }

    /// 每帧检查；恢复失败时限频，不阻塞每个 500ms 快照。
    pub fn enforce(&mut self) {
        if !self.owns_pid_file
            || self.rules.iter().all(|key| self.is_blocked(key))
            || self
                .last_restore
                .is_some_and(|last| last.elapsed() < Duration::from_secs(5))
        {
            return;
        }
        self.last_restore = Some(Instant::now());
        if self.engine.is_none() {
            self.engine_error = self.open_engine().err();
            if self.engine.is_none() {
                return;
            }
        }
        self.apply_all();
    }

    pub fn counters(&self) -> (u64, u64) {
        (0, 0)
    }

    fn open_engine(&mut self) -> Result<(), String> {
        self.close_engine()?;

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
            return Err(nt_err(tr("打开 WFP 引擎", "Open WFP engine"), status));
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
            return Err(nt_err(tr("注册 WFP provider", "Register WFP provider"), status));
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
            return Err(nt_err(tr("注册 WFP sublayer", "Register WFP sublayer"), status));
        }

        self.engine = Some(engine);
        self.applied.clear();
        Ok(())
    }

    fn close_engine(&mut self) -> Result<(), String> {
        if let Some(engine) = self.engine {
            let status = unsafe { wfpk::FwpmEngineClose0(engine) };
            if !nt_ok(status) {
                return Err(nt_err(tr("关闭 WFP 引擎", "Close WFP engine"), status));
            }
        }
        self.engine = None;
        self.applied.clear();
        self.rule_errors.clear();
        Ok(())
    }

    fn apply_all(&mut self) {
        let keys: Vec<String> = self.rules.clone().into_iter().collect();
        for key in keys {
            if self.is_blocked(&key) {
                continue;
            }
            if let Err(e) = self.add_app(&key) {
                if self.startup_note.is_none() {
                    self.startup_note = Some(crate::tfmt!("恢复拦截规则失败：{e}", "Failed to restore block rules: {e}"));
                }
            }
        }
    }

    fn add_app(&mut self, key: &str) -> Result<(), String> {
        let result = self.install_filters(key);
        self.record_rule_result(key, &result);
        result
    }

    fn record_rule_result(&mut self, key: &str, result: &Result<(), String>) {
        if let Err(e) = result {
            self.rule_errors.insert(key.to_string(), e.clone());
        } else {
            self.rule_errors.remove(key);
        }
    }

    fn install_filters(&mut self, key: &str) -> Result<(), String> {
        // 重复阻断不先撤销已经生效的规则。
        if self.is_blocked(key) {
            return Ok(());
        }
        let Some(engine) = self.engine else {
            return Err(tr("WFP 引擎未启动", "WFP engine is not running").to_string());
        };
        let exe = exe_from_key(key)
            .filter(|e| absolute_exe(e))
            .ok_or_else(|| tr("拿不到可执行文件全路径", "Cannot get full executable path").to_string())?;
        let exe = long_path(exe);

        let mut path = wide(&exe);
        let mut blob: *mut wfp::FWP_BYTE_BLOB = std::ptr::null_mut();
        let code = unsafe { wfp::FwpmGetAppIdFromFileName0(PCWSTR(path.as_mut_ptr()), &mut blob) };
        if code != 0 || blob.is_null() {
            return Err(win32_err(tr("生成 app-id", "Build app-id"), code));
        }

        let begin = unsafe { wfpk::FwpmTransactionBegin0(engine, 0) };
        if !nt_ok(begin) {
            free_blob(blob);
            return Err(nt_err(tr("开始 WFP 事务", "Begin WFP transaction"), begin));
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
            return Err(nt_err(tr("提交 WFP 事务", "Commit WFP transaction"), commit));
        }

        self.applied.insert(key.to_string(), ids);
        Ok(())
    }

    fn remove_app(&mut self, key: &str) -> Result<(), String> {
        let engine = self.engine;
        self.remove_app_with(key, |ids| {
            let engine = engine.ok_or_else(|| tr("WFP 引擎未启动", "WFP engine is not running").to_string())?;
            let begin = unsafe { wfpk::FwpmTransactionBegin0(engine, 0) };
            if !nt_ok(begin) {
                return Err(nt_err(tr("开始 WFP 删除事务", "Begin WFP delete transaction"), begin));
            }
            for &id in ids {
                let status = unsafe { wfpk::FwpmFilterDeleteById0(engine, id) };
                if !nt_ok(status) && status != STATUS_FWP_FILTER_NOT_FOUND {
                    let _ = unsafe { wfpk::FwpmTransactionAbort0(engine) };
                    return Err(nt_err(tr("删除 WFP 过滤器", "Delete WFP filter"), status));
                }
            }
            let commit = unsafe { wfpk::FwpmTransactionCommit0(engine) };
            if !nt_ok(commit) {
                let _ = unsafe { wfpk::FwpmTransactionAbort0(engine) };
                return Err(nt_err(tr("提交 WFP 删除事务", "Commit WFP delete transaction"), commit));
            }
            Ok(())
        })
    }

    fn remove_app_with(
        &mut self,
        key: &str,
        delete: impl FnOnce(&[u64]) -> Result<(), String>,
    ) -> Result<(), String> {
        let result = match self.applied.get(key) {
            Some(ids) => delete(ids),
            None => Ok(()),
        };
        if result.is_ok() {
            self.applied.remove(key);
        }
        self.record_rule_result(key, &result);
        result
    }

    fn change_intent(
        &mut self,
        path: &std::path::Path,
        key: &str,
        desired: bool,
    ) -> Result<(), String> {
        if let Some(e) = &self.load_error {
            return Err(crate::tfmt!("{e}；为保留现有文件，修复后请重启服务", "{e}; existing file kept, restart the service after fixing"));
        }
        if self.rules.contains(key) == desired {
            return Ok(());
        }
        let mut staged = self.rules.clone();
        if desired {
            staged.insert(key.to_string());
        } else {
            staged.remove(key);
        }
        save_rules_at(path, &staged)?;
        self.rules = staged;
        Ok(())
    }
}

fn save_rules_at(path: &std::path::Path, rules: &BTreeSet<String>) -> Result<(), String> {
    use std::io::Write;
    use std::os::windows::ffi::OsStrExt;
    use std::sync::atomic::{AtomicU64, Ordering};
    use windows::Win32::Storage::FileSystem::{
        MoveFileExW, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH,
    };

    static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);
    let doc = serde_json::json!({"version": 1, "rules": rules, "security_level": "low"});
    let bytes =
        serde_json::to_vec_pretty(&doc).map_err(|e| crate::tfmt!("编码 rules.json 失败：{e}", "Failed to encode rules.json: {e}"))?;
    // 同目录、独占创建，不复用或截断其它写入者/上次崩溃留下的临时文件。
    let (temp, mut file) = loop {
        let temp = path.with_file_name(format!(
            ".rules-{}-{}.tmp",
            std::process::id(),
            NEXT_TEMP.fetch_add(1, Ordering::Relaxed)
        ));
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)
        {
            Ok(file) => break (temp, file),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(crate::tfmt!("创建 rules.json 临时文件失败：{e}", "Failed to create rules.json temp file: {e}")),
        }
    };
    let write_result = file.write_all(&bytes).and_then(|()| file.sync_all());
    drop(file);
    let result = write_result
        .map_err(|e| crate::tfmt!("写入 rules.json 临时文件失败：{e}", "Failed to write rules.json temp file: {e}"))
        .and_then(|()| {
            let wide = |p: &std::path::Path| -> Vec<u16> {
                p.as_os_str()
                    .encode_wide()
                    .chain(std::iter::once(0))
                    .collect()
            };
            let from = wide(&temp);
            let to = wide(path);
            // 不允许跨卷复制降级；失败则保留旧文件。
            unsafe {
                MoveFileExW(
                    PCWSTR(from.as_ptr()),
                    PCWSTR(to.as_ptr()),
                    MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
                )
            }
            .map_err(|e| crate::tfmt!("原子替换 rules.json 失败：{e}", "Failed to atomically replace rules.json: {e}"))
        });
    if result.is_err() {
        let _ = std::fs::remove_file(temp);
    }
    result
}

impl Default for Guard {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        // dynamic session：关句柄即摘掉本次加的所有过滤器。
        let _ = self.close_engine();
        if self.owns_pid_file {
            release_pid_file();
        }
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
        return Err(nt_err(tr("添加 WFP 过滤器", "Add WFP filter"), status));
    }
    Ok(id)
}

fn free_blob(blob: *mut wfp::FWP_BYTE_BLOB) {
    let mut raw = blob as *mut core::ffi::c_void;
    unsafe { wfpk::FwpmFreeMemory0(&mut raw) };
}

fn read_rules_at(path: &std::path::Path) -> Result<BTreeSet<String>, String> {
    #[derive(serde::Deserialize)]
    struct RulesDoc {
        rules: BTreeSet<String>,
    }
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(BTreeSet::new()),
        Err(e) => return Err(crate::tfmt!("读取 rules.json 失败：{e}", "Failed to read rules.json: {e}")),
    };
    serde_json::from_str::<RulesDoc>(&text)
        .map(|doc| doc.rules)
        .map_err(|e| crate::tfmt!("解析 rules.json 失败：{e}", "Failed to parse rules.json: {e}"))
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
        return Err(tr("需要管理员权限", "Administrator privileges required").to_string());
    }
    if !absolute_exe(exe) {
        return Err(crate::tfmt!("不是绝对路径：{exe}", "Not an absolute path: {exe}"));
    }
    let mut g = Guard::observer();
    g.open_engine()?;
    let key = format!("{exe}#0");
    let result = g.add_app(&key);
    let close = g.close_engine();
    result.and(close)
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

    struct TestDir(PathBuf);

    impl TestDir {
        fn new() -> Self {
            use std::sync::atomic::{AtomicU64, Ordering};
            static NEXT: AtomicU64 = AtomicU64::new(0);
            loop {
                let path = std::env::temp_dir().join(format!(
                    "skynet-firewall-test-{}-{}",
                    std::process::id(),
                    NEXT.fetch_add(1, Ordering::Relaxed)
                ));
                match std::fs::create_dir(&path) {
                    Ok(()) => return Self(path),
                    Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                    Err(e) => panic!("{e}"),
                }
            }
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn failed_atomic_replace_preserves_the_previous_document() {
        use std::os::windows::fs::OpenOptionsExt;
        use windows::Win32::Storage::FileSystem::{FILE_SHARE_READ, FILE_SHARE_WRITE};
        let temp = TestDir::new();
        let path = temp.0.join("rules.json");
        let old = br#"{"version":1,"rules":["old"],"security_level":"low"}"#;
        std::fs::write(&path, old).unwrap();
        let _lock = std::fs::OpenOptions::new()
            .read(true)
            .share_mode((FILE_SHARE_READ | FILE_SHARE_WRITE).0)
            .open(&path)
            .unwrap();
        assert!(save_rules_at(&path, &BTreeSet::from(["new".to_string()])).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), old);
        assert_eq!(std::fs::read_dir(&temp.0).unwrap().count(), 1);
    }

    #[test]
    fn disk_failure_does_not_change_in_memory_intent() {
        let temp = TestDir::new();
        let impossible = temp.0.join("missing-parent").join("rules.json");
        let mut guard = Guard::observer();
        let key = r"C:\App\app.exe#0";
        assert!(guard.change_intent(&impossible, key, true).is_err());
        assert!(!guard.rules.contains(key));
        guard.rules.insert(key.to_string());
        assert!(guard.change_intent(&impossible, key, false).is_err());
        assert!(guard.rules.contains(key));
    }

    #[test]
    fn delete_failure_retains_filter_ids_for_retry() {
        let mut guard = Guard::observer();
        let key = r"C:\App\app.exe#0";
        guard.applied.insert(key.to_string(), vec![1, 2, 3, 4]);
        assert!(guard
            .remove_app_with(key, |_| Err("delete failed".into()))
            .is_err());
        assert!(guard.is_blocked(key));
        assert_eq!(guard.rule_count(), 0);
        assert_eq!(guard.rule_keys(), vec![key]);
        assert_eq!(
            guard.rule_state(key),
            RuleState {
                desired: false,
                effective: true,
                error: Some("delete failed".into()),
            }
        );
        guard
            .remove_app_with(key, |ids| {
                assert_eq!(ids, &[1, 2, 3, 4]);
                Ok(())
            })
            .unwrap();
        assert!(!guard.is_blocked(key));
    }

    #[test]
    fn saved_intent_does_not_imply_effective_blocking() {
        let mut guard = Guard::observer();
        let key = r"C:\App\app.exe#0";
        guard.rules.insert(key.to_string());
        assert!(!guard.is_blocked(key));
    }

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
    fn version_one_document_roundtrips_and_rule_intent_reloads() {
        let temp = TestDir::new();
        let path = temp.0.join("rules.json");
        assert!(read_rules_at(&path).unwrap().is_empty());
        std::fs::write(
            &path,
            r#"{"version":1,"rules":["existing"],"security_level":"low"}"#,
        )
        .unwrap();
        let mut guard = Guard::observer();
        guard.load_intent(&path);
        guard.change_intent(&path, "new", true).unwrap();
        let doc: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(
            doc,
            serde_json::json!({"version": 1, "rules": ["existing", "new"], "security_level": "low"})
        );
        guard.change_intent(&path, "existing", false).unwrap();
        assert_eq!(
            read_rules_at(&path).unwrap(),
            BTreeSet::from(["new".into()])
        );
    }

    #[test]
    fn malformed_or_unreadable_rules_are_not_overwritten() {
        let temp = TestDir::new();
        let path = temp.0.join("rules.json");
        let mut guard = Guard::observer();
        let broken = br#"{"rules":[true]}"#;
        std::fs::write(&path, broken).unwrap();
        guard.load_intent(&path);
        assert!(guard.load_error().unwrap().contains("解析"));
        assert!(guard.change_intent(&path, "new", true).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), broken);
        assert!(read_rules_at(&temp.0).unwrap_err().contains("读取"));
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

    /// app-id 由路径生成：带 8.3 短名的路径必须先展开成长名，否则过滤器挂上也不生效。
    #[cfg(windows)]
    #[test]
    fn long_path_expands_8_3_short_names() {
        use windows::core::PCWSTR;
        use windows::Win32::Storage::FileSystem::GetShortPathNameW;
        let temp = TestDir::new();
        let long_file = temp.0.join("skynet-long-application-name-test.exe");
        std::fs::write(&long_file, b"x").unwrap();
        let long = long_file.to_string_lossy().to_string();
        let src = wide(&long);
        let mut buf = vec![0u16; 1024];
        let n = unsafe { GetShortPathNameW(PCWSTR(src.as_ptr()), Some(&mut buf[..])) };
        assert!(n > 0, "GetShortPathNameW 失败");
        let short = String::from_utf16(&buf[..n as usize]).unwrap();
        // 临时目录本身可能就是短名（如 C:\Users\SKYNET~1.CLU\...），所以拿展开后的长名比。
        // 有些卷禁用了 8.3 短名，此时 short == long，断言仍然成立（无短名可展开）。
        let canonical = long_path(&long);
        assert_eq!(
            long_path(&short).to_lowercase(),
            canonical.to_lowercase(),
            "短名 {short} 应展开回 {canonical}（原始路径 {long}）"
        );
        assert!(long_path(&canonical).eq_ignore_ascii_case(&canonical));
    }
}
