//! 按应用阻断（Windows 第一版）。
//!
//! 做法：给目标 exe 在 Windows 防火墙里加两条 `program=` 规则（出站 + 入站），
//! 规则名由应用键哈希得到，卸载时按名字删掉。然后按五元组断掉已建立的
//! IPv4 连接（`SetTcpEntry` + `DELETE_TCB`）——防火墙规则只管新连接，
//! 不掐旧的，用户会看到「点了阻断还在传」。
//!
//! 语义边界（必须让用户知道）：
//! - 按 **exe 路径** 匹配，这个 exe 的所有实例都断，不区分用户；
//! - 不填 `remoteip`，所以是本机所有网络；
//! - Windows 防火墙不提供拦截计数器，`counters()` 恒为 (0, 0)；
//! - IPv6 已建立连接无法用 `SetTcpEntry` 删除，规则生效后新连接仍会被挡。
//!
//! 为什么不直接上 WFP：WFP 的 app-id 过滤更精确、可按用户，但需要自己
//! 建 provider/sublayer/filter，代码量和排障成本高一个数量级。第一版先用
//! Windows 防火墙把「按应用断网」跑通，`Guard` 的接口保持不变，后续可替换。

use crate::model::Conn;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::process::Command;

const RULE_PREFIX: &str = "SkynetFirewall";
/// 不弹控制台窗口。`CREATE_NO_WINDOW`
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

pub fn data_dir() -> PathBuf {
    std::env::var_os("ProgramData")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\ProgramData"))
        .join("SkynetFirewall")
}

pub fn rules_file() -> PathBuf {
    data_dir().join("rules.json")
}

fn applied_file() -> PathBuf {
    data_dir().join("applied.json")
}

fn pid_file() -> PathBuf {
    data_dir().join("helper.pid")
}

/// 应用键 → exe 路径。键的格式是 `exe#uid`，Windows 版 uid 恒为 0。
pub fn exe_from_key(key: &str) -> Option<&str> {
    key.rsplit_once('#').map(|(exe, _)| exe).or(Some(key))
}

fn hash64(s: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in s.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

/// 规则名只由应用键决定，重启后能按同一名字删干净。
fn rule_name(key: &str, direction: &str) -> String {
    format!("{RULE_PREFIX}-{:016x}-{direction}", hash64(key))
}

fn run_netsh(args: &[String]) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    let out = Command::new("netsh")
        .args(args)
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| format!("启动 netsh 失败：{e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        // netsh 的输出是控制台代码页（中文系统是 GBK），这里不做转码，
        // 只给出可操作的提示；具体原因看事件查看器或手动跑同一条命令。
        let code = out.status.code().unwrap_or(-1);
        Err(format!(
            "netsh 返回 {code}（需要管理员权限，或防火墙服务未运行）"
        ))
    }
}

/// 规则参数单独构造，测试才能锁住「带空格的 exe 路径必须是一个 argv」。
fn add_rule_args(name: &str, exe: &str, direction: &str) -> Vec<String> {
    vec![
        "advfirewall".into(),
        "firewall".into(),
        "add".into(),
        "rule".into(),
        format!("name={name}"),
        format!("dir={direction}"),
        "action=block".into(),
        format!("program={exe}"),
        "enable=yes".into(),
        "profile=any".into(),
        "description=Skynet Firewall per-app block".into(),
    ]
}

fn delete_rule_args(name: &str) -> Vec<String> {
    vec![
        "advfirewall".into(),
        "firewall".into(),
        "delete".into(),
        "rule".into(),
        format!("name={name}"),
    ]
}

fn rule_exists(name: &str) -> bool {
    use std::os::windows::process::CommandExt;
    let name_arg = format!("name={name}");
    Command::new("netsh")
        .args(["advfirewall", "firewall", "show", "rule", &name_arg])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

fn add_rule(name: &str, exe: &str, direction: &str) -> Result<(), String> {
    // 同名规则已存在时 netsh 会报错；先删再建，保证幂等。
    // 不存在时 delete 会返回非 0，这里故意忽略，紧接着的 add 才是结果。
    let _ = run_netsh(&delete_rule_args(name));
    run_netsh(&add_rule_args(name, exe, direction))
}

fn delete_rule(name: &str) -> Result<(), String> {
    if !rule_exists(name) {
        return Ok(());
    }
    run_netsh(&delete_rule_args(name))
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
    /// 当前真正挂在防火墙上的规则：key → 规则名。
    applied: BTreeMap<String, Vec<String>>,
    /// 启动阶段积累的错误（没提权、路径不可用），由 helper 塞进第一帧 notice。
    startup_note: Option<String>,
}

impl Guard {
    /// 只观测、不碰防火墙的实例（`fwhelper --once` 用）。
    /// 不能走 `new()`：那会清掉正在运行的 helper 挂着的规则。
    pub fn observer() -> Self {
        Self {
            rules: BTreeSet::new(),
            applied: BTreeMap::new(),
            startup_note: None,
        }
    }

    pub fn new() -> Self {
        // 没提权就不要碰 ProgramData：否则会以普通用户身份把目录建出来，
        // 之后管理员写进去的规则和账本就落在用户可改的位置，「证据」就不成立了。
        if !crate::platform::windows::is_elevated() {
            return Self {
                rules: read_rules(),
                applied: BTreeMap::new(),
                startup_note: Some("未以管理员运行，已保存的拦截规则不会生效".to_string()),
            };
        }

        let dir = data_dir();
        let _ = std::fs::create_dir_all(&dir);

        let mut note = None;
        match claim_pid_file() {
            Ok(true) => {}
            Ok(false) => {
                // 别接管、也别清理：另一个 helper 正在用这些规则。
                return Self {
                    rules: read_rules(),
                    applied: BTreeMap::new(),
                    startup_note: Some("已有一个 fwhelper 在运行，本次不接管防火墙".to_string()),
                };
            }
            Err(e) => note = Some(format!("写 helper.pid 失败：{e}")),
        }

        // 上一次进程可能被强杀，盘上记着的规则名要先删掉，避免留下幽灵规则。
        let old = read_applied();
        for name in old.values().flatten() {
            let _ = delete_rule(name);
        }
        let rules = read_rules();
        // applied.json 也可能在「加完规则、还没写盘」的窗口里被强杀。
        // 规则名是确定性的，按用户意图再删一遍，双保险。
        for key in &rules {
            let _ = delete_rule(&rule_name(key, "out"));
            let _ = delete_rule(&rule_name(key, "in"));
        }
        write_applied(&BTreeMap::new());

        let mut g = Self {
            rules,
            applied: BTreeMap::new(),
            startup_note: note,
        };

        // 用户意图直接落到防火墙上：应用没在跑也先建规则，等它出现就生效。
        if !g.rules.is_empty() {
            if !crate::platform::windows::is_elevated() {
                g.startup_note = Some("未以管理员运行，已保存的拦截规则不会生效".to_string());
            } else {
                for key in g.rules.clone() {
                    if let Some(exe) = exe_from_key(&key) {
                        if let Err(e) = g.apply(&key, exe) {
                            g.startup_note = Some(format!("恢复拦截规则失败：{e}"));
                            break;
                        }
                    }
                }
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

    /// 添加意图并立刻落到防火墙。失败时意图仍保留：
    /// 用户点过就记住，下次启动继续尝试。
    pub fn block(&mut self, key: &str, _pids: &[i32]) -> Result<(), String> {
        let exe = exe_from_key(key)
            .filter(|e| e.contains('\\') || e.contains(':'))
            .ok_or_else(|| "拿不到该应用的可执行文件路径，无法按程序拦截".to_string())?
            .to_string();

        self.rules.insert(key.to_string());
        self.save_rules();
        self.apply(key, &exe)
    }

    pub fn unblock(&mut self, key: &str) -> Result<(), String> {
        if !crate::platform::windows::is_elevated() {
            return Err("需要管理员权限才能改 Windows 防火墙".to_string());
        }
        self.rules.remove(key);
        self.save_rules();
        self.remove_applied(key);
        Ok(())
    }

    /// 摘掉当前生效的防火墙规则，但保留用户意图。GUI 关闭 / helper 退出走这里。
    pub fn release(&mut self) -> Result<(), String> {
        for (_, names) in std::mem::take(&mut self.applied) {
            for name in names {
                let _ = delete_rule(&name);
            }
        }
        write_applied(&self.applied);
        Ok(())
    }

    /// 进程重启、规则被外部删掉时补回来。每帧调用成本很低（只查内存）。
    pub fn enforce(&mut self, key: &str) {
        if self.applied.contains_key(key) {
            return;
        }
        if let Some(exe) = exe_from_key(key) {
            if exe.contains('\\') || exe.contains(':') {
                let _ = self.apply(key, exe);
            }
        }
    }

    pub fn counters(&self) -> (u64, u64) {
        (0, 0)
    }

    fn apply(&mut self, key: &str, exe: &str) -> Result<(), String> {
        if !crate::platform::windows::is_elevated() {
            return Err("需要管理员权限才能改 Windows 防火墙".to_string());
        }
        let out_name = rule_name(key, "out");
        let in_name = rule_name(key, "in");
        add_rule(&out_name, exe, "out")?;
        if let Err(e) = add_rule(&in_name, exe, "in") {
            let _ = delete_rule(&out_name);
            return Err(e);
        }
        self.applied
            .insert(key.to_string(), vec![out_name, in_name]);
        write_applied(&self.applied);
        Ok(())
    }

    fn remove_applied(&mut self, key: &str) {
        if let Some(names) = self.applied.remove(key) {
            for name in names {
                let _ = delete_rule(&name);
            }
            write_applied(&self.applied);
        } else {
            // 内存里没有也按固定名字删一次，处理「上次没删干净」的情况。
            let _ = delete_rule(&rule_name(key, "out"));
            let _ = delete_rule(&rule_name(key, "in"));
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
        // 正常退出会先走 release()；这里兜底，保证 helper 退出后不留幽灵规则。
        let _ = self.release();
        release_pid_file();
    }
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

fn read_applied() -> BTreeMap<String, Vec<String>> {
    let Ok(text) = std::fs::read_to_string(applied_file()) else {
        return BTreeMap::new();
    };
    serde_json::from_str(&text).unwrap_or_default()
}

fn write_applied(applied: &BTreeMap<String, Vec<String>>) {
    let _ = std::fs::write(
        applied_file(),
        serde_json::to_string_pretty(applied).unwrap_or_default(),
    );
}

fn claim_pid_file() -> Result<bool, String> {
    let path = pid_file();
    if let Ok(text) = std::fs::read_to_string(&path) {
        if let Ok(pid) = text.trim().parse::<u32>() {
            if pid != std::process::id() && process_alive(pid) {
                return Ok(false);
            }
        }
    }
    std::fs::write(&path, std::process::id().to_string()).map_err(|e| e.to_string())?;
    Ok(true)
}

/// 运维入口：`fwhelper --release`。按 applied.json 摘掉所有规则，不动用户意图。
pub fn release_all() -> Result<(), String> {
    let applied = read_applied();
    let mut first_err = None;
    for name in applied.values().flatten() {
        if let Err(e) = delete_rule(name) {
            first_err.get_or_insert(e);
        }
    }
    // 规则名是确定性的：applied.json 丢了也能按用户意图把规则清干净。
    for key in read_rules() {
        for dir in ["out", "in"] {
            if let Err(e) = delete_rule(&rule_name(&key, dir)) {
                first_err.get_or_insert(e);
            }
        }
    }
    write_applied(&BTreeMap::new());
    release_pid_file();
    match first_err {
        Some(e) => Err(e),
        None => Ok(()),
    }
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

/// 断掉已经建立的 IPv4 TCP 连接。规则只管新连接，这一步不能省。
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
    fn rule_names_are_stable_and_direction_specific() {
        let a = rule_name(r"C:\App\a.exe#0", "out");
        let b = rule_name(r"C:\App\a.exe#0", "out");
        let c = rule_name(r"C:\App\a.exe#0", "in");
        assert_eq!(a, b);
        assert_ne!(a, c);
        assert!(a.starts_with("SkynetFirewall-"));
    }

    #[test]
    fn different_apps_get_different_names() {
        assert_ne!(
            rule_name(r"C:\App\a.exe#0", "out"),
            rule_name(r"C:\App\b.exe#0", "out")
        );
    }

    #[test]
    fn program_path_with_spaces_stays_one_argument() {
        let exe = r"C:\Program Files\Some App\app.exe";
        let args = add_rule_args("SkynetFirewall-x-out", exe, "out");
        assert!(args.contains(&format!("program={exe}")));
        assert!(args.contains(&"action=block".to_string()));
        assert!(args.contains(&"dir=out".to_string()));
        assert!(args.contains(&"profile=any".to_string()));
        // 路径不能被拆成两段
        assert!(!args.iter().any(|a| a == "Files\\Some"));
    }

    #[test]
    fn delete_uses_the_same_rule_name() {
        let name = rule_name(r"C:\App\a.exe#0", "in");
        let args = delete_rule_args(&name);
        assert_eq!(args[2], "delete");
        assert!(args.contains(&format!("name={name}")));
    }
}
