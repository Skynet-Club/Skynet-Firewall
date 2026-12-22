//! Windows 平台后端。
//!
//! 观测：`GetExtendedTcpTable` / `GetExtendedUdpTable`（自带 pid）+
//! `GetPerTcpConnectionEStats` 取每条 TCP 连接的累计字节，两次采样差分。
//!
//! 阻断不在这里：`Backend::block` 委托给 `crate::firewall::Guard`，
//! 由 helper 用 WFP 的 `ALE_APP_ID` 过滤器实现，界面无需知道内核细节。

use crate::model::{Conn, SecurityLevel, Snapshot};

pub trait Backend {
    fn snapshot(&mut self, my_uid: u32) -> Snapshot;
    fn is_privileged(&self) -> bool;
    fn block(&mut self, key: &str, pids: &[i32], conns: &[Conn]) -> Result<(), String>;
    fn unblock(&mut self, key: &str) -> Result<(), String>;
    fn release(&mut self) -> Result<(), String>;
    fn set_security_level(&mut self, level: SecurityLevel) -> Result<(), String>;
    fn security_level(&self) -> SecurityLevel;
    fn counters(&self) -> (u64, u64);
}
pub mod windows {
    //! Windows 观测后端：连接清单 + 进程路径 + 每条 TCP 连接的累计字节。
    //!
    //! - 连接清单来自 `GetExtendedTcpTable` / `GetExtendedUdpTable`，自带 pid；
    //! - pid → 可执行路径走 Toolhelp32 快照 + `QueryFullProcessImageNameW`；
    //! - TCP 字节速率用 `GetPerTcpConnectionEStats`（IPv4 与 IPv6 各一路）两次采样差分；
    //! - 阻断委托给 `crate::firewall::Guard`（WFP `ALE_APP_ID` 过滤器）。

    use super::Backend;
    use crate::i18n::tr;
    use crate::firewall::Guard;
    use crate::model::{AppKind, AppNet, Conn, SecurityLevel, Snapshot};
    use std::collections::{HashMap, HashSet};
    use std::mem::size_of;
    use std::net::{Ipv4Addr, Ipv6Addr};
    use std::os::windows::ffi::OsStrExt;
    use std::time::{Duration, Instant};

    use windows::core::{PCWSTR, PWSTR};
    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::NetworkManagement::IpHelper::{
        GetExtendedTcpTable, GetExtendedUdpTable, GetPerTcp6ConnectionEStats,
        GetPerTcpConnectionEStats, SetPerTcp6ConnectionEStats, SetPerTcpConnectionEStats,
        TCP_ESTATS_DATA_ROD_v0, TCP_ESTATS_DATA_RW_v0, TcpConnectionEstatsData, MIB_TCP6ROW,
        MIB_TCP6ROW_OWNER_PID, MIB_TCP6TABLE_OWNER_PID, MIB_TCPROW_LH, MIB_TCPROW_LH_0,
        MIB_TCPROW_OWNER_PID, MIB_TCPTABLE_OWNER_PID, MIB_TCP_STATE, MIB_UDP6ROW_OWNER_PID,
        MIB_UDP6TABLE_OWNER_PID, MIB_UDPROW_OWNER_PID, MIB_UDPTABLE_OWNER_PID,
        TCP_TABLE_OWNER_PID_ALL, UDP_TABLE_OWNER_PID,
    };
    use windows::Win32::Networking::WinSock::{IN6_ADDR, IN6_ADDR_0};
    use windows::Win32::Security::{
        GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY,
    };
    use windows::Win32::Storage::FileSystem::{
        GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW,
    };
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };
    use windows::Win32::System::Threading::{
        GetCurrentProcess, OpenProcess, OpenProcessToken, QueryFullProcessImageNameW,
        PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    const AF_INET: u32 = 2;
    const AF_INET6: u32 = 23;
    const ERROR_INSUFFICIENT_BUFFER: u32 = 122;
    /// 明细留全（阻断时要逐条断既有连接），界面只显示前 30 条。
    /// 快照里每个应用只保留前 40 条连接：界面只显示 30 条，阻断时再按 pid 重扫。
    /// 以前是 500，每秒序列化几万个字符串，纯属浪费。
    const MAX_CONNS_PER_APP: usize = 40;

    /// 一条 TCP 连接在两次采样之间的稳定身份。pid 会复用，所以把四元组也带上。
    #[derive(Clone, PartialEq, Eq, Hash)]
    struct ConnKey {
        pid: u32,
        local: String,
        local_port: u16,
        remote: String,
        remote_port: u16,
    }

    struct ObsConn {
        pid: u32,
        proto: &'static str,
        local: String,
        local_port: u16,
        remote: String,
        remote_port: u16,
        state: String,
        listen: bool,
        sent: u64,
        recv: u64,
        up_bps: f64,
        down_bps: f64,
        delta_up: u64,
        delta_down: u64,
    }

    type EstatsSample = (Instant, HashMap<ConnKey, (u64, u64)>);

    /// 进程元数据缓存：默认 2 秒一刷。Toolhelp 全量快照（~9ms）+ 每 pid 的
    /// exe/用户/会话查询没必要每 500ms 重做；PID 复用由关闭进程前的 exe 复核兜底。
    struct MetaCache {
        at: Instant,
        table: HashMap<u32, ProcInfo>,
        pids: HashMap<u32, PidMeta>,
    }

    struct PidMeta {
        exe: String,
        name: String,
        user: String,
        session: String,
        session_id: Option<u32>,
    }

    const META_TTL: Duration = Duration::from_secs(2);

    pub struct WindowsBackend {
        /// 上一轮 ESTATS 采样：时间点 + 每条连接的累计字节。
        prev: Option<EstatsSample>,
        /// 应用维度的累计字节（只增不减，界面行序靠它保持稳定）。
        totals: HashMap<String, (u64, u64)>,
        vendor_cache: HashMap<String, String>,
        /// 已经调用过 SetPerTcpConnectionEStats 的连接。这个调用很贵，
        /// 每条连接只做一次，之后每秒只 Get。
        estats_enabled: HashSet<ConnKey>,
        /// 当前进程所属账户，启动后不会变，只查一次。
        me: Option<String>,
        meta: Option<MetaCache>,
        guard: Guard,
    }

    impl WindowsBackend {
        pub fn new() -> Self {
            Self {
                prev: None,
                totals: HashMap::new(),
                vendor_cache: HashMap::new(),
                estats_enabled: HashSet::new(),
                me: None,
                meta: None,
                guard: Guard::new(),
            }
        }

        /// `--once` / 排障用：只读观测，不接管防火墙、不清理别人的规则。
        pub fn new_observer() -> Self {
            Self {
                prev: None,
                totals: HashMap::new(),
                vendor_cache: HashMap::new(),
                estats_enabled: HashSet::new(),
                me: None,
                meta: None,
                guard: Guard::observer(),
            }
        }

        /// 启动阶段的问题（没提权、pid 文件冲突），由服务塞进第一帧。
        pub fn take_note(&mut self) -> Option<String> {
            self.guard.take_note()
        }

        pub(crate) fn sync_app_rule_state(&self, app: &mut AppNet) {
            app.set_rule_state(self.guard.rule_state(&app.key));
        }

        pub(crate) fn rule_count(&self) -> usize {
            self.guard.rule_count()
        }
    }

    /// 给关闭进程用：核对 pid 现在跑的还是不是我们要关的那个 exe（pid 会复用）。
    pub fn process_exe(pid: u32) -> Option<String> {
        full_exe(pid)
    }

    /// 进程所在会话。Session 0 是服务会话，≥1 是交互式用户会话。
    pub fn process_session(pid: u32) -> Option<u32> {
        use ::windows::Win32::System::RemoteDesktop::ProcessIdToSessionId;
        let mut session = 0u32;
        unsafe { ProcessIdToSessionId(pid, &mut session) }.ok()?;
        Some(session)
    }

    fn app_kind(exe: &str, session: Option<u32>, user: &str) -> AppKind {
        let base = exe
            .rsplit(['\\', '/'])
            .next()
            .unwrap_or(exe)
            .to_ascii_lowercase();
        // 这几个是内核/会话/安全核心，不是普通服务；结束它们的后果比普通服务严重得多。
        const CORE: &[&str] = &[
            "system",
            "[system process]",
            "smss.exe",
            "csrss.exe",
            "wininit.exe",
            "services.exe",
            "lsass.exe",
            "winlogon.exe",
        ];
        if CORE.contains(&base.as_str()) {
            return AppKind::System;
        }
        if session == Some(0) {
            return AppKind::Service;
        }
        // 普通用户读不到服务进程的 session/token 时，按账户兜底；
        // 否则 --once 这类非管理员快照会把所有服务标成“应用”。
        let u = user.to_ascii_lowercase();
        let system_user = u.is_empty()
            || u == "system"
            || u.ends_with("\\system")
            || u.contains("local service")
            || u.contains("network service")
            || u.starts_with("nt service\\")
            || u.starts_with("nt authority\\");
        if session.is_none() && system_user {
            AppKind::Service
        } else {
            AppKind::App
        }
    }

    fn kind_rank(kind: AppKind) -> u8 {
        match kind {
            AppKind::App => 0,
            AppKind::Service => 1,
            AppKind::System => 2,
        }
    }

    impl Default for WindowsBackend {
        fn default() -> Self {
            Self::new()
        }
    }

    fn ipv4(addr: u32) -> String {
        // MIB 表里 IPv4 地址按网络字节序存进 DWORD，`to_le_bytes` 还原成内存里的 octets。
        Ipv4Addr::from(addr.to_le_bytes()).to_string()
    }

    fn ipv6(addr: [u8; 16]) -> String {
        Ipv6Addr::from(addr).to_string()
    }

    fn port(raw: u32) -> u16 {
        // 端口也是网络字节序，只取低 16 位再按大端解释。
        u16::from_be(raw as u16)
    }

    fn tcp_state(code: u32) -> (&'static str, bool) {
        match code {
            2 => ("LISTEN", true),
            3 => ("SYN-SENT", false),
            4 => ("SYN-RECV", false),
            5 => ("ESTAB", false),
            6 => ("FIN-WAIT-1", false),
            7 => ("FIN-WAIT-2", false),
            8 => ("CLOSE-WAIT", false),
            9 => ("CLOSING", false),
            10 => ("LAST-ACK", false),
            11 => ("TIME-WAIT", false),
            12 => ("DELETE-TCB", false),
            _ => ("CLOSED", false),
        }
    }

    fn wide(buf: &[u16]) -> String {
        let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        String::from_utf16_lossy(&buf[..end])
    }

    fn peer(addr: &str, port: u16) -> String {
        if port == 0 {
            format!("{addr}:*")
        } else {
            format!("{addr}:{port}")
        }
    }

    fn row_lh_v4(row: &MIB_TCPROW_OWNER_PID) -> MIB_TCPROW_LH {
        MIB_TCPROW_LH {
            Anonymous: MIB_TCPROW_LH_0 {
                dwState: row.dwState,
            },
            dwLocalAddr: row.dwLocalAddr,
            dwLocalPort: row.dwLocalPort,
            dwRemoteAddr: row.dwRemoteAddr,
            dwRemotePort: row.dwRemotePort,
        }
    }

    fn enable_estats_v4(row: &MIB_TCPROW_OWNER_PID) -> bool {
        let row_lh = row_lh_v4(row);
        let rw = TCP_ESTATS_DATA_RW_v0 {
            EnableCollection: true,
        };
        let rw_buf = unsafe {
            std::slice::from_raw_parts(
                &rw as *const TCP_ESTATS_DATA_RW_v0 as *const u8,
                size_of::<TCP_ESTATS_DATA_RW_v0>(),
            )
        };
        unsafe { SetPerTcpConnectionEStats(&row_lh, TcpConnectionEstatsData, rw_buf, 0, 0) == 0 }
    }

    fn read_estats_v4(row: &MIB_TCPROW_OWNER_PID) -> Option<(u64, u64)> {
        let row_lh = row_lh_v4(row);
        let mut data = TCP_ESTATS_DATA_ROD_v0::default();
        let buf = unsafe {
            std::slice::from_raw_parts_mut(
                &mut data as *mut TCP_ESTATS_DATA_ROD_v0 as *mut u8,
                size_of::<TCP_ESTATS_DATA_ROD_v0>(),
            )
        };
        let ret = unsafe {
            GetPerTcpConnectionEStats(
                &row_lh,
                TcpConnectionEstatsData,
                None,
                0,
                None,
                0,
                Some(buf),
                0,
            )
        };
        (ret == 0).then_some((data.DataBytesOut, data.DataBytesIn))
    }

    fn row_lh_v6(row: &MIB_TCP6ROW_OWNER_PID) -> MIB_TCP6ROW {
        MIB_TCP6ROW {
            State: MIB_TCP_STATE(row.dwState as i32),
            LocalAddr: IN6_ADDR {
                u: IN6_ADDR_0 {
                    Byte: row.ucLocalAddr,
                },
            },
            dwLocalScopeId: row.dwLocalScopeId,
            dwLocalPort: row.dwLocalPort,
            RemoteAddr: IN6_ADDR {
                u: IN6_ADDR_0 {
                    Byte: row.ucRemoteAddr,
                },
            },
            dwRemoteScopeId: row.dwRemoteScopeId,
            dwRemotePort: row.dwRemotePort,
        }
    }

    fn enable_estats_v6(row: &MIB_TCP6ROW_OWNER_PID) -> bool {
        let row6 = row_lh_v6(row);
        let rw = TCP_ESTATS_DATA_RW_v0 {
            EnableCollection: true,
        };
        let rw_buf = unsafe {
            std::slice::from_raw_parts(
                &rw as *const TCP_ESTATS_DATA_RW_v0 as *const u8,
                size_of::<TCP_ESTATS_DATA_RW_v0>(),
            )
        };
        unsafe { SetPerTcp6ConnectionEStats(&row6, TcpConnectionEstatsData, rw_buf, 0, 0) == 0 }
    }

    fn read_estats_v6(row: &MIB_TCP6ROW_OWNER_PID) -> Option<(u64, u64)> {
        let row6 = row_lh_v6(row);
        let mut data = TCP_ESTATS_DATA_ROD_v0::default();
        let buf = unsafe {
            std::slice::from_raw_parts_mut(
                &mut data as *mut TCP_ESTATS_DATA_ROD_v0 as *mut u8,
                size_of::<TCP_ESTATS_DATA_ROD_v0>(),
            )
        };
        let ret = unsafe {
            GetPerTcp6ConnectionEStats(
                &row6,
                TcpConnectionEstatsData,
                None,
                0,
                None,
                0,
                Some(buf),
                0,
            )
        };
        (ret == 0).then_some((data.DataBytesOut, data.DataBytesIn))
    }

    fn tcp_table_v4() -> Vec<MIB_TCPROW_OWNER_PID> {
        let mut buf: Vec<u8> = Vec::new();
        for _ in 0..4 {
            let mut size = buf.len() as u32;
            let ptr = if buf.is_empty() {
                None
            } else {
                Some(buf.as_mut_ptr() as *mut core::ffi::c_void)
            };
            let ret = unsafe {
                GetExtendedTcpTable(ptr, &mut size, false, AF_INET, TCP_TABLE_OWNER_PID_ALL, 0)
            };
            if ret == 0 {
                if buf.is_empty() {
                    return Vec::new();
                }
                unsafe {
                    let table = buf.as_ptr() as *const MIB_TCPTABLE_OWNER_PID;
                    let n = (*table).dwNumEntries as usize;
                    if n == 0 {
                        return Vec::new();
                    }
                    return std::slice::from_raw_parts((*table).table.as_ptr(), n).to_vec();
                }
            }
            if ret != ERROR_INSUFFICIENT_BUFFER {
                return Vec::new();
            }
            buf.resize(size as usize, 0);
        }
        Vec::new()
    }

    fn tcp_table_v6() -> Vec<MIB_TCP6ROW_OWNER_PID> {
        let mut buf: Vec<u8> = Vec::new();
        for _ in 0..4 {
            let mut size = buf.len() as u32;
            let ptr = if buf.is_empty() {
                None
            } else {
                Some(buf.as_mut_ptr() as *mut core::ffi::c_void)
            };
            let ret = unsafe {
                GetExtendedTcpTable(ptr, &mut size, false, AF_INET6, TCP_TABLE_OWNER_PID_ALL, 0)
            };
            if ret == 0 {
                if buf.is_empty() {
                    return Vec::new();
                }
                unsafe {
                    let table = buf.as_ptr() as *const MIB_TCP6TABLE_OWNER_PID;
                    let n = (*table).dwNumEntries as usize;
                    if n == 0 {
                        return Vec::new();
                    }
                    return std::slice::from_raw_parts((*table).table.as_ptr(), n).to_vec();
                }
            }
            if ret != ERROR_INSUFFICIENT_BUFFER {
                return Vec::new();
            }
            buf.resize(size as usize, 0);
        }
        Vec::new()
    }

    fn udp_table_v4() -> Vec<MIB_UDPROW_OWNER_PID> {
        let mut buf: Vec<u8> = Vec::new();
        for _ in 0..4 {
            let mut size = buf.len() as u32;
            let ptr = if buf.is_empty() {
                None
            } else {
                Some(buf.as_mut_ptr() as *mut core::ffi::c_void)
            };
            let ret = unsafe {
                GetExtendedUdpTable(ptr, &mut size, false, AF_INET, UDP_TABLE_OWNER_PID, 0)
            };
            if ret == 0 {
                if buf.is_empty() {
                    return Vec::new();
                }
                unsafe {
                    let table = buf.as_ptr() as *const MIB_UDPTABLE_OWNER_PID;
                    let n = (*table).dwNumEntries as usize;
                    if n == 0 {
                        return Vec::new();
                    }
                    return std::slice::from_raw_parts((*table).table.as_ptr(), n).to_vec();
                }
            }
            if ret != ERROR_INSUFFICIENT_BUFFER {
                return Vec::new();
            }
            buf.resize(size as usize, 0);
        }
        Vec::new()
    }

    fn udp_table_v6() -> Vec<MIB_UDP6ROW_OWNER_PID> {
        let mut buf: Vec<u8> = Vec::new();
        for _ in 0..4 {
            let mut size = buf.len() as u32;
            let ptr = if buf.is_empty() {
                None
            } else {
                Some(buf.as_mut_ptr() as *mut core::ffi::c_void)
            };
            let ret = unsafe {
                GetExtendedUdpTable(ptr, &mut size, false, AF_INET6, UDP_TABLE_OWNER_PID, 0)
            };
            if ret == 0 {
                if buf.is_empty() {
                    return Vec::new();
                }
                unsafe {
                    let table = buf.as_ptr() as *const MIB_UDP6TABLE_OWNER_PID;
                    let n = (*table).dwNumEntries as usize;
                    if n == 0 {
                        return Vec::new();
                    }
                    return std::slice::from_raw_parts((*table).table.as_ptr(), n).to_vec();
                }
            }
            if ret != ERROR_INSUFFICIENT_BUFFER {
                return Vec::new();
            }
            buf.resize(size as usize, 0);
        }
        Vec::new()
    }

    struct ProcInfo {
        name: String,
        parent: u32,
    }

    fn process_table() -> HashMap<u32, ProcInfo> {
        let mut out = HashMap::new();
        let snap = match unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) } {
            Ok(h) => h,
            Err(_) => return out,
        };
        let mut entry = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut ok = unsafe { Process32FirstW(snap, &mut entry).is_ok() };
        while ok {
            out.insert(
                entry.th32ProcessID,
                ProcInfo {
                    name: wide(&entry.szExeFile),
                    parent: entry.th32ParentProcessID,
                },
            );
            ok = unsafe { Process32NextW(snap, &mut entry).is_ok() };
        }
        unsafe {
            let _ = CloseHandle(snap);
        }
        out
    }

    /// 进程所属的 Windows 账户，格式 `DOMAIN\user`。拿不到（受保护进程）就是空串。
    fn user_of(pid: u32) -> String {
        use windows::core::PWSTR;
        use windows::Win32::Security::{
            GetTokenInformation, LookupAccountSidW, TokenUser, SID_NAME_USE, TOKEN_QUERY,
            TOKEN_USER,
        };
        use windows::Win32::System::Threading::{
            OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION,
        };

        let process = match unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) } {
            Ok(h) => h,
            Err(_) => return String::new(),
        };
        let mut token = HANDLE::default();
        let opened = unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut token) };
        let _ = unsafe { CloseHandle(process) };
        if opened.is_err() {
            return String::new();
        }

        let mut len = 0u32;
        let _ = unsafe { GetTokenInformation(token, TokenUser, None, 0, &mut len) };
        if len == 0 {
            let _ = unsafe { CloseHandle(token) };
            return String::new();
        }
        let mut buf = vec![0u8; len as usize];
        let got = unsafe {
            GetTokenInformation(
                token,
                TokenUser,
                Some(buf.as_mut_ptr() as *mut core::ffi::c_void),
                len,
                &mut len,
            )
        };
        let _ = unsafe { CloseHandle(token) };
        if got.is_err() {
            return String::new();
        }

        let user = unsafe { &*(buf.as_ptr() as *const TOKEN_USER) };
        let mut name = [0u16; 256];
        let mut name_len = name.len() as u32;
        let mut domain = [0u16; 256];
        let mut domain_len = domain.len() as u32;
        let mut kind = SID_NAME_USE(0);
        let ok = unsafe {
            LookupAccountSidW(
                None,
                user.User.Sid,
                Some(PWSTR(name.as_mut_ptr())),
                &mut name_len,
                Some(PWSTR(domain.as_mut_ptr())),
                &mut domain_len,
                &mut kind,
            )
        };
        if ok.is_err() {
            return String::new();
        }
        let name = String::from_utf16_lossy(&name[..name_len as usize]);
        let domain = String::from_utf16_lossy(&domain[..domain_len as usize]);
        if domain.is_empty() {
            name
        } else {
            format!("{domain}\\{name}")
        }
    }

    /// 「谁在动手」：父链上第一个既不是 shell、也不是系统常驻的进程。
    /// 找不到就返回空串，界面不显示这一行，不编一个假来源。
    fn session_of(pid: u32, table: &HashMap<u32, ProcInfo>, app_name: &str) -> String {
        const SHELLS: &[&str] = &[
            "cmd.exe",
            "powershell.exe",
            "pwsh.exe",
            "windowsterminal.exe",
            "conhost.exe",
            "bash.exe",
            "wsl.exe",
            "explorer.exe",
        ];
        const SYSTEM: &[&str] = &[
            "system",
            "smss.exe",
            "csrss.exe",
            "wininit.exe",
            "winlogon.exe",
            "services.exe",
            "lsass.exe",
            "svchost.exe",
        ];

        let mut cur = pid;
        for _ in 0..16 {
            let Some(info) = table.get(&cur) else {
                return String::new();
            };
            let parent = info.parent;
            if parent == 0 || parent == cur {
                return String::new();
            }
            let Some(p) = table.get(&parent) else {
                return String::new();
            };
            let lower = p.name.to_ascii_lowercase();
            if !p.name.is_empty()
                && lower != app_name.to_ascii_lowercase()
                && !SHELLS.contains(&lower.as_str())
                && !SYSTEM.contains(&lower.as_str())
            {
                return p.name.clone();
            }
            cur = parent;
        }
        String::new()
    }

    fn full_exe(pid: u32) -> Option<String> {
        let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()? };
        let mut buf = vec![0u16; 32768];
        let mut len = buf.len() as u32;
        let ret = unsafe {
            QueryFullProcessImageNameW(
                handle,
                PROCESS_NAME_WIN32,
                PWSTR(buf.as_mut_ptr()),
                &mut len,
            )
        };
        unsafe {
            let _ = CloseHandle(handle);
        }
        ret.ok()?;
        if len == 0 {
            None
        } else {
            Some(String::from_utf16_lossy(&buf[..len as usize]))
        }
    }

    fn display_name(exe: &str) -> String {
        exe.rsplit('\\')
            .next()
            .filter(|s| !s.is_empty())
            .unwrap_or(tr("未知应用", "Unknown app"))
            .to_string()
    }

    fn wide_z(s: &str) -> Vec<u16> {
        let mut v: Vec<u16> = s.encode_utf16().collect();
        v.push(0);
        v
    }

    fn company_name(exe: &str) -> Option<String> {
        let path = wide_z(exe);
        let mut handle = 0u32;
        let size = unsafe { GetFileVersionInfoSizeW(PCWSTR(path.as_ptr()), Some(&mut handle)) };
        if size == 0 {
            return None;
        }
        let mut buf: Vec<u8> = vec![0; size as usize];
        unsafe {
            GetFileVersionInfoW(
                PCWSTR(path.as_ptr()),
                Some(handle),
                size,
                buf.as_mut_ptr() as *mut core::ffi::c_void,
            )
            .ok()?
        };
        let trans_key = wide_z("\\VarFileInfo\\Translation");
        let mut trans_ptr: *mut core::ffi::c_void = std::ptr::null_mut();
        let mut trans_len = 0u32;
        let ok = unsafe {
            VerQueryValueW(
                buf.as_ptr() as *const core::ffi::c_void,
                PCWSTR(trans_key.as_ptr()),
                &mut trans_ptr,
                &mut trans_len,
            )
            .as_bool()
        };
        if !ok || trans_ptr.is_null() || trans_len < 4 {
            return None;
        }
        let t = unsafe { *(trans_ptr as *const u16) };
        let cp = unsafe { *(trans_ptr as *const u16).add(1) };
        let key = format!("\\StringFileInfo\\{t:04x}{cp:04x}\\CompanyName");
        let key_z = wide_z(&key);
        let mut val_ptr: *mut core::ffi::c_void = std::ptr::null_mut();
        let mut val_len = 0u32;
        let ok = unsafe {
            VerQueryValueW(
                buf.as_ptr() as *const core::ffi::c_void,
                PCWSTR(key_z.as_ptr()),
                &mut val_ptr,
                &mut val_len,
            )
            .as_bool()
        };
        if !ok || val_ptr.is_null() || val_len <= 1 {
            return None;
        }
        let n = (val_len as usize / 2).saturating_sub(1);
        let s = unsafe { std::slice::from_raw_parts(val_ptr as *const u16, n) };
        let name = String::from_utf16_lossy(s).trim().to_string();
        if name.is_empty() {
            None
        } else {
            Some(name)
        }
    }

    pub(crate) fn vendor_of(exe: &str) -> String {
        let base = exe.rsplit('\\').next().unwrap_or(exe).to_ascii_lowercase();
        const KNOWN: &[(&str, &str)] = &[
            ("chrome.exe", "Google"),
            ("msedge.exe", "Microsoft"),
            ("firefox.exe", "Mozilla"),
            ("iexplore.exe", "Microsoft"),
            ("weixin.exe", "腾讯"),
            ("wechat.exe", "腾讯"),
            ("qq.exe", "腾讯"),
            ("qqmusic.exe", "腾讯"),
            ("feishu.exe", "字节跳动"),
            ("lark.exe", "字节跳动"),
            ("dingtalk.exe", "阿里巴巴"),
            ("cloudmusic.exe", "网易"),
            ("spotify.exe", "Spotify"),
            ("steam.exe", "Valve"),
            ("code.exe", "Microsoft"),
            ("cursor.exe", "Anysphere"),
            ("obsidian.exe", "Obsidian"),
            ("notepad.exe", "Microsoft"),
            ("explorer.exe", "Microsoft"),
            ("svchost.exe", "Microsoft"),
            ("system", "Microsoft"),
            ("powershell.exe", "Microsoft"),
            ("cmd.exe", "Microsoft"),
        ];
        if let Some((_, vendor)) = KNOWN.iter().find(|(k, _)| *k == base) {
            // 表里是 const，不能调 tr()；到这里再做一次语言映射（只有中文厂商名需要翻）。
            let en = match *vendor {
                "腾讯" => "Tencent",
                "字节跳动" => "ByteDance",
                "阿里巴巴" => "Alibaba",
                "网易" => "NetEase",
                other => other,
            };
            return tr(vendor, en).to_string();
        }
        company_name(exe).unwrap_or_else(|| tr("未知", "Unknown").into())
    }

    /// 当前进程是不是 LocalSystem。服务以 SYSTEM 跑，`TokenElevation` 不一定可靠。
    pub fn is_local_system() -> bool {
        use windows::Win32::Security::{
            CreateWellKnownSid, EqualSid, GetTokenInformation, TokenUser, WinLocalSystemSid, PSID,
            TOKEN_QUERY, TOKEN_USER,
        };
        use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

        unsafe {
            let mut token = HANDLE::default();
            if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_err() {
                return false;
            }
            let mut len = 0u32;
            let _ = GetTokenInformation(token, TokenUser, None, 0, &mut len);
            if len == 0 {
                let _ = CloseHandle(token);
                return false;
            }
            let mut buf = vec![0u8; len as usize];
            let got = GetTokenInformation(
                token,
                TokenUser,
                Some(buf.as_mut_ptr() as *mut core::ffi::c_void),
                len,
                &mut len,
            );
            let _ = CloseHandle(token);
            if got.is_err() {
                return false;
            }
            let user = &*(buf.as_ptr() as *const TOKEN_USER);
            let mut sid = [0u8; 68];
            let mut sid_len = sid.len() as u32;
            if CreateWellKnownSid(
                WinLocalSystemSid,
                None,
                Some(PSID(sid.as_mut_ptr() as *mut core::ffi::c_void)),
                &mut sid_len,
            )
            .is_err()
            {
                return false;
            }
            EqualSid(
                user.User.Sid,
                PSID(sid.as_mut_ptr() as *mut core::ffi::c_void),
            )
            .is_ok()
        }
    }

    /// 能改 WFP 的身份：管理员，或 LocalSystem 服务。
    pub fn is_privileged() -> bool {
        is_elevated() || is_local_system()
    }

    pub fn is_elevated() -> bool {
        unsafe {
            let mut token = HANDLE::default();
            if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_err() {
                return false;
            }
            let mut elevation = TOKEN_ELEVATION::default();
            let mut len = size_of::<TOKEN_ELEVATION>() as u32;
            let ok = GetTokenInformation(
                token,
                TokenElevation,
                Some(&mut elevation as *mut TOKEN_ELEVATION as *mut core::ffi::c_void),
                len,
                &mut len,
            );
            let _ = CloseHandle(token);
            ok.is_ok() && elevation.TokenIsElevated != 0
        }
    }

    pub fn relaunch_elevated() -> bool {
        let exe = match std::env::current_exe() {
            Ok(p) => p,
            Err(_) => return false,
        };
        let mut path: Vec<u16> = exe.as_os_str().encode_wide().collect();
        path.push(0);
        let h = unsafe {
            ShellExecuteW(
                None,
                windows::core::w!("runas"),
                PCWSTR(path.as_ptr()),
                PCWSTR::null(),
                PCWSTR::null(),
                SW_SHOWNORMAL,
            )
        };
        (h.0 as isize) > 32
    }

    /// 按 pid 重扫当前 TCP 连接，只给「点阻断」这一刻用。
    /// 快照里的 conn_list 被截到 40 条，不能拿它去断旧连接。
    fn collect_conns_for_pids(pids: &[i32]) -> Vec<Conn> {
        let want: HashSet<u32> = pids.iter().filter(|p| **p > 0).map(|p| *p as u32).collect();
        if want.is_empty() {
            return Vec::new();
        }
        let mut out = Vec::new();
        for row in tcp_table_v4() {
            if !want.contains(&row.dwOwningPid) {
                continue;
            }
            let (state, listen) = tcp_state(row.dwState);
            if listen {
                continue;
            }
            let remote = ipv4(row.dwRemoteAddr);
            let rport = port(row.dwRemotePort);
            out.push(Conn {
                proto: "tcp".into(),
                local_addr: ipv4(row.dwLocalAddr),
                local_port: port(row.dwLocalPort),
                peer: peer(&remote, rport),
                state: state.into(),
                listen: false,
                ..Default::default()
            });
        }
        for row in tcp_table_v6() {
            if !want.contains(&row.dwOwningPid) {
                continue;
            }
            let (state, listen) = tcp_state(row.dwState);
            if listen {
                continue;
            }
            let remote = ipv6(row.ucRemoteAddr);
            let rport = port(row.dwRemotePort);
            out.push(Conn {
                proto: "tcp".into(),
                local_addr: ipv6(row.ucLocalAddr),
                local_port: port(row.dwLocalPort),
                peer: peer(&remote, rport),
                state: state.into(),
                listen: false,
                ..Default::default()
            });
        }
        out
    }

    impl Backend for WindowsBackend {
        fn snapshot(&mut self, _my_uid: u32) -> Snapshot {
            let now = Instant::now();
            let dt = self
                .prev
                .as_ref()
                .map(|(t, _)| now.duration_since(*t).as_secs_f64())
                .unwrap_or(0.0);
            let prev_map = self.prev.as_ref().map(|(_, m)| m);
            let mut new_prev: HashMap<ConnKey, (u64, u64)> = HashMap::new();
            let mut obs: Vec<ObsConn> = Vec::new();

            for row in tcp_table_v4() {
                let local = ipv4(row.dwLocalAddr);
                let remote = ipv4(row.dwRemoteAddr);
                let (state, listen) = tcp_state(row.dwState);
                let key = ConnKey {
                    pid: row.dwOwningPid,
                    local: local.clone(),
                    local_port: port(row.dwLocalPort),
                    remote: remote.clone(),
                    remote_port: port(row.dwRemotePort),
                };
                let bytes = if state == "ESTAB" && !listen {
                    if !self.estats_enabled.contains(&key) && enable_estats_v4(&row) {
                        self.estats_enabled.insert(key.clone());
                    }
                    if self.estats_enabled.contains(&key) {
                        read_estats_v4(&row)
                    } else {
                        None
                    }
                } else {
                    None
                };
                let sent = bytes.map(|(s, _)| s).unwrap_or(0);
                let recv = bytes.map(|(_, r)| r).unwrap_or(0);
                let prev_bytes = prev_map.and_then(|m| m.get(&key));
                let (up_bps, down_bps) = match prev_bytes {
                    Some((ps, pr)) if dt > 0.0 => (
                        sent.saturating_sub(*ps) as f64 / dt,
                        recv.saturating_sub(*pr) as f64 / dt,
                    ),
                    _ => (0.0, 0.0),
                };
                let delta_up = match prev_bytes {
                    Some(&(ps, _)) => sent.saturating_sub(ps),
                    None => sent,
                };
                let delta_down = match prev_bytes {
                    Some(&(_, pr)) => recv.saturating_sub(pr),
                    None => recv,
                };
                new_prev.insert(key, (sent, recv));
                obs.push(ObsConn {
                    pid: row.dwOwningPid,
                    proto: "tcp",
                    local: local.clone(),
                    local_port: port(row.dwLocalPort),
                    remote,
                    remote_port: port(row.dwRemotePort),
                    state: state.to_string(),
                    listen,
                    sent,
                    recv,
                    up_bps,
                    down_bps,
                    delta_up,
                    delta_down,
                });
            }

            for row in tcp_table_v6() {
                let local = ipv6(row.ucLocalAddr);
                let remote = ipv6(row.ucRemoteAddr);
                let (state, listen) = tcp_state(row.dwState);
                let key = ConnKey {
                    pid: row.dwOwningPid,
                    local: local.clone(),
                    local_port: port(row.dwLocalPort),
                    remote: remote.clone(),
                    remote_port: port(row.dwRemotePort),
                };
                let bytes = if state == "ESTAB" && !listen {
                    if !self.estats_enabled.contains(&key) && enable_estats_v6(&row) {
                        self.estats_enabled.insert(key.clone());
                    }
                    if self.estats_enabled.contains(&key) {
                        read_estats_v6(&row)
                    } else {
                        None
                    }
                } else {
                    None
                };
                let sent = bytes.map(|(s, _)| s).unwrap_or(0);
                let recv = bytes.map(|(_, r)| r).unwrap_or(0);
                let prev_bytes = prev_map.and_then(|m| m.get(&key));
                let (up_bps, down_bps) = match prev_bytes {
                    Some((ps, pr)) if dt > 0.0 => (
                        sent.saturating_sub(*ps) as f64 / dt,
                        recv.saturating_sub(*pr) as f64 / dt,
                    ),
                    _ => (0.0, 0.0),
                };
                let delta_up = match prev_bytes {
                    Some(&(ps, _)) => sent.saturating_sub(ps),
                    None => sent,
                };
                let delta_down = match prev_bytes {
                    Some(&(_, pr)) => recv.saturating_sub(pr),
                    None => recv,
                };
                new_prev.insert(key, (sent, recv));
                obs.push(ObsConn {
                    pid: row.dwOwningPid,
                    proto: "tcp",
                    local: local.clone(),
                    local_port: port(row.dwLocalPort),
                    remote,
                    remote_port: port(row.dwRemotePort),
                    state: state.to_string(),
                    listen,
                    sent,
                    recv,
                    up_bps,
                    down_bps,
                    delta_up,
                    delta_down,
                });
            }

            // 连接关闭后把「已启用 ESTATS」的记录丢掉，否则这张表只增不减。
            self.estats_enabled.retain(|k| new_prev.contains_key(k));

            for row in udp_table_v4() {
                obs.push(ObsConn {
                    pid: row.dwOwningPid,
                    proto: "udp",
                    local: ipv4(row.dwLocalAddr),
                    local_port: port(row.dwLocalPort),
                    remote: "0.0.0.0".to_string(),
                    remote_port: 0,
                    state: "UNCONN".to_string(),
                    listen: false,
                    sent: 0,
                    recv: 0,
                    up_bps: 0.0,
                    down_bps: 0.0,
                    delta_up: 0,
                    delta_down: 0,
                });
            }

            for row in udp_table_v6() {
                obs.push(ObsConn {
                    pid: row.dwOwningPid,
                    proto: "udp",
                    local: ipv6(row.ucLocalAddr),
                    local_port: port(row.dwLocalPort),
                    remote: "::".to_string(),
                    remote_port: 0,
                    state: "UNCONN".to_string(),
                    listen: false,
                    sent: 0,
                    recv: 0,
                    up_bps: 0.0,
                    down_bps: 0.0,
                    delta_up: 0,
                    delta_down: 0,
                });
            }

            if self.me.is_none() {
                self.me = Some(user_of(std::process::id()));
            }
            if self
                .meta
                .as_ref()
                .is_none_or(|m| m.at.elapsed() >= META_TTL)
            {
                self.meta = Some(MetaCache {
                    at: Instant::now(),
                    table: process_table(),
                    pids: HashMap::new(),
                });
            }
            let me = self.me.clone().unwrap_or_default();
            let mut apps: HashMap<String, AppNet> = HashMap::new();

            for c in &obs {
                let meta = self.meta.as_mut().expect("meta cache");
                if !meta.pids.contains_key(&c.pid) {
                    let exe = full_exe(c.pid).unwrap_or_else(|| {
                        meta.table
                            .get(&c.pid)
                            .map(|p| p.name.clone())
                            .unwrap_or_else(|| format!("pid {}", c.pid))
                    });
                    let name = display_name(&exe);
                    let user = user_of(c.pid);
                    let session = session_of(c.pid, &meta.table, &name);
                    let session_id = process_session(c.pid);
                    meta.pids.insert(
                        c.pid,
                        PidMeta {
                            exe,
                            name,
                            user,
                            session,
                            session_id,
                        },
                    );
                }
                let pm = &meta.pids[&c.pid];
                let exe = pm.exe.clone();
                let name = pm.name.clone();
                let user = pm.user.clone();
                let session = pm.session.clone();
                let session_id = pm.session_id;
                let kind = app_kind(&exe, session_id, &user);
                let key = format!("{exe}#0");
                let totals = self.totals.entry(key.clone()).or_insert((0, 0));
                totals.0 = totals.0.saturating_add(c.delta_up);
                totals.1 = totals.1.saturating_add(c.delta_down);
                let vendor = self
                    .vendor_cache
                    .entry(exe.clone())
                    .or_insert_with(|| vendor_of(&exe))
                    .clone();

                let entry = apps.entry(key.clone()).or_insert_with(|| AppNet {
                    key: key.clone(),
                    name,
                    exe: exe.clone(),
                    kind,
                    vendor,
                    uid: 0,
                    user: user.clone(),
                    mine: !me.is_empty() && user.eq_ignore_ascii_case(&me),
                    session: session.clone(),
                    ..Default::default()
                });
                // 同一个 exe 可能既有服务实例又有用户实例；类型取更强的那个。
                if kind_rank(kind) > kind_rank(entry.kind) {
                    entry.kind = kind;
                }
                entry.conns += 1;
                entry.up_bps += c.up_bps;
                entry.down_bps += c.down_bps;
                if c.listen && c.local_port > 0 {
                    entry.listen_ports.push(c.local_port);
                }
                entry.pids.push(c.pid as i32);
                if entry.conn_list.len() < MAX_CONNS_PER_APP {
                    entry.conn_list.push(Conn {
                        proto: c.proto.to_string(),
                        local_addr: c.local.clone(),
                        local_port: c.local_port,
                        peer: peer(&c.remote, c.remote_port),
                        state: c.state.clone(),
                        listen: c.listen,
                        up_bps: c.up_bps,
                        down_bps: c.down_bps,
                        sent: c.sent,
                        recv: c.recv,
                        domain: String::new(),
                    });
                }
            }

            let mut apps: Vec<AppNet> = apps.into_values().collect();
            for app in &mut apps {
                if let Some((up, down)) = self.totals.get(&app.key) {
                    app.total_up = *up;
                    app.total_down = *down;
                }
                app.listen_ports.sort_unstable();
                app.listen_ports.dedup();
                app.pids.sort_unstable();
                app.pids.dedup();
            }

            // 已保存的规则或解除失败的过滤器都占一行，即使没有活跃连接。
            self.guard.enforce();
            for key in self.guard.rule_keys() {
                if !apps.iter().any(|a| a.key == key) {
                    let exe = crate::firewall::exe_from_key(&key)
                        .unwrap_or_default()
                        .to_string();
                    let name = exe
                        .rsplit('\\')
                        .next()
                        .filter(|s| !s.is_empty())
                        .unwrap_or(tr("未知应用", "Unknown app"))
                        .to_string();
                    apps.push(AppNet {
                        key: key.clone(),
                        name,
                        exe,
                        vendor: tr("应用未运行", "Not running").to_string(),
                        uid: 0,
                        user: String::new(),
                        ..Default::default()
                    });
                }
            }

            for app in &mut apps {
                self.sync_app_rule_state(app);
            }

            // 长期运行别让累计表和厂商缓存无限长。超过阈值才清，
            // 正常桌面几百个 key 根本到不了这里。
            if self.totals.len() > 256 {
                let live: HashSet<&str> = apps.iter().map(|a| a.key.as_str()).collect();
                self.totals.retain(|k, _| live.contains(k.as_str()));
            }
            if self.vendor_cache.len() > 1024 {
                let live: HashSet<&str> = apps.iter().map(|a| a.exe.as_str()).collect();
                self.vendor_cache.retain(|k, _| live.contains(k.as_str()));
            }

            // 排序键只用只增不减的累计流量，避免每秒按瞬时带宽重排、行乱跳。
            apps.sort_by(|a, b| {
                (b.total_up + b.total_down)
                    .cmp(&(a.total_up + a.total_down))
                    .then(a.name.cmp(&b.name))
            });

            self.prev = Some((now, new_prev));

            Snapshot {
                ts: crate::model::now_unix(),
                privileged: self.is_privileged(),
                apps,
                error: self.guard.load_error(),
                notice: None,
                security_level: SecurityLevel::Low,
                rule_count: self.guard.rule_count(),
                ..Default::default()
            }
        }

        fn is_privileged(&self) -> bool {
            is_privileged()
        }

        fn block(&mut self, key: &str, pids: &[i32], conns: &[Conn]) -> Result<(), String> {
            // 顺序不能反：先上规则挡新连接，再断既有的。反过来的话，
            // 断开的一瞬间应用重连会成功，用户会看到「点了阻断还在传」。
            self.guard.block(key, pids)?;
            // 快照里的 conn_list 只留 40 条，断旧连接必须按 pid 重扫。
            let _ = conns;
            let all = collect_conns_for_pids(pids);
            crate::firewall::kill_established(&all);
            Ok(())
        }

        fn unblock(&mut self, key: &str) -> Result<(), String> {
            self.guard.unblock(key)
        }

        fn release(&mut self) -> Result<(), String> {
            self.guard.release()
        }

        fn set_security_level(&mut self, _level: SecurityLevel) -> Result<(), String> {
            Err(tr("Windows 第一版不做入站端口防护（需要 WFP 才能正确排除回环）", "Windows v1 does not filter inbound ports (WFP is needed to exclude loopback correctly)").into())
        }

        fn security_level(&self) -> SecurityLevel {
            SecurityLevel::Low
        }

        fn counters(&self) -> (u64, u64) {
            self.guard.counters()
        }
    }
}

/// 火柴盒模式：去掉 Windows 11 的圆角和灰色 DWM 边框，让窗口就是一块纯黑。
/// 退出火柴盒时恢复默认；Win10 不支持这些属性，调用失败直接忽略。
pub fn set_mini_window_chrome(hwnd: isize, mini: bool) {
    use ::windows::Win32::Foundation::HWND;
    use ::windows::Win32::Graphics::Dwm::{
        DwmSetWindowAttribute, DWMWA_BORDER_COLOR, DWMWA_COLOR_DEFAULT, DWMWA_COLOR_NONE,
        DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DEFAULT, DWMWCP_DONOTROUND,
        DWM_WINDOW_CORNER_PREFERENCE,
    };

    let hwnd = HWND(hwnd as *mut core::ffi::c_void);
    let (border, corner) = if mini {
        (DWMWA_COLOR_NONE, DWMWCP_DONOTROUND)
    } else {
        (DWMWA_COLOR_DEFAULT, DWMWCP_DEFAULT)
    };
    unsafe {
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_BORDER_COLOR,
            &border as *const u32 as *const core::ffi::c_void,
            std::mem::size_of::<u32>() as u32,
        );
        let corner: DWM_WINDOW_CORNER_PREFERENCE = corner;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &corner as *const DWM_WINDOW_CORNER_PREFERENCE as *const core::ffi::c_void,
            std::mem::size_of::<DWM_WINDOW_CORNER_PREFERENCE>() as u32,
        );
    }

    // 火柴盒只留桌面浮窗和托盘入口：用 TOOLWINDOW 把任务栏按钮（以及
    // Alt-Tab 项）拿掉；弹回大窗时恢复 APPWINDOW。
    use ::windows::Win32::UI::WindowsAndMessaging::{
        GetWindowLongPtrW, SetWindowLongPtrW, SetWindowPos, GWL_EXSTYLE, SWP_FRAMECHANGED,
        SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOOWNERZORDER, SWP_NOSIZE, SWP_NOZORDER, WS_EX_APPWINDOW,
        WS_EX_TOOLWINDOW,
    };
    let app = WS_EX_APPWINDOW.0 as isize;
    let tool = WS_EX_TOOLWINDOW.0 as isize;
    unsafe {
        let mut style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        style = if mini {
            (style & !app) | tool
        } else {
            (style & !tool) | app
        };
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, style);
        let _ = SetWindowPos(
            hwnd,
            None,
            0,
            0,
            0,
            0,
            SWP_NOMOVE
                | SWP_NOSIZE
                | SWP_NOZORDER
                | SWP_NOOWNERZORDER
                | SWP_NOACTIVATE
                | SWP_FRAMECHANGED,
        );
    }
}

/// 当前前台窗口所属 PID。拿不到就返回 None。
pub fn foreground_pid() -> Option<u32> {
    use ::windows::Win32::UI::WindowsAndMessaging::{
        GetForegroundWindow, GetWindowThreadProcessId,
    };
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.0.is_null() {
            return None;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        (pid != 0).then_some(pid)
    }
}

/// 把当前进程的工作集还给系统。隐藏到托盘后调用：GUI 只剩数据轮询，
/// 没必要继续把字体/GPU 页面压在物理内存里。
pub fn trim_working_set() {
    use ::windows::Win32::System::ProcessStatus::EmptyWorkingSet;
    use ::windows::Win32::System::Threading::GetCurrentProcess;
    unsafe {
        let _ = EmptyWorkingSet(GetCurrentProcess());
    }
}

// Same-HWND monitor geometry is isolated from the service backend.
#[path = "app/placement.rs"]
pub(crate) mod placement;

pub fn backend() -> impl Backend {
    windows::WindowsBackend::new()
}

/// 用系统默认浏览器打开网址。失败不报错、不阻塞界面。
pub fn open_url(url: &str) {
    let _ = std::process::Command::new("cmd")
        .args(["/C", "start", "", url])
        .spawn();
}

/// Windows 没有 uid；应用键统一是 `exe#0`。
pub fn current_uid() -> u32 {
    0
}

#[cfg(test)]
mod snapshot_bench {
    use super::*;

    /// 采样一帧的成本拆解（release 下跑）。只读观察，不开 WFP。
    #[test]
    #[ignore = "opt-in release microbenchmark"]
    fn bench_snapshot_breakdown() {
        let mut be = windows::WindowsBackend::new_observer();
        for _ in 0..3 {
            let _ = be.snapshot(0);
        }
        let n = 20;
        let t = std::time::Instant::now();
        let mut snap = crate::model::Snapshot::default();
        for _ in 0..n {
            snap = be.snapshot(0);
        }
        let snapshot_ms = t.elapsed().as_secs_f64() * 1000.0 / n as f64;
        let t = std::time::Instant::now();
        for _ in 0..n {
            let _ = crate::sensors::collect(&snap);
        }
        let sensors_ms = t.elapsed().as_secs_f64() * 1000.0 / n as f64;
        let t = std::time::Instant::now();
        for _ in 0..n {
            let _ = serde_json::to_vec(&snap).unwrap();
        }
        let serialize_ms = t.elapsed().as_secs_f64() * 1000.0 / n as f64;
        println!(
            "snapshot={snapshot_ms:.2}ms sensors={sensors_ms:.2}ms serialize={serialize_ms:.2}ms apps={}",
            snap.apps.len()
        );
    }
}
