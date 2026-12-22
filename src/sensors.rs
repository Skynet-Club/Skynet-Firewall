//! 传感器能力观测（0.4.0）。
//!
//! 数据源：每个已登录用户的
//! `HKU\<SID>\Software\Microsoft\Windows\CurrentVersion\CapabilityAccessManager\ConsentStore`
//! 下的 `webcam` / `microphone` / `location`。
//! 只读取最近一次开始/结束时间，不读取内容；加速度传感器只查存在性。

use crate::model::{SensorDevice, SensorUsage, Snapshot};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::io::Write;
use std::path::PathBuf;

/// ConsentStore 的 NonPackaged 子键把 `\` 替换成 `#`，这里还原成 exe 路径。
pub fn decode_path_key(key: &str) -> String {
    key.replace('#', "\\")
}

/// FILETIME（100ns since 1601-01-01 UTC）转 Unix 秒；0 表示未设置。
pub fn filetime_to_unix(ft: u64) -> Option<u64> {
    if ft == 0 {
        return None;
    }
    const EPOCH_DIFF_SECS: u64 = 11_644_473_600;
    let secs = ft / 10_000_000;
    Some(secs.saturating_sub(EPOCH_DIFF_SECS))
}

/// 活跃判断：`LastUsedTimeStop == 0` 且对应进程还活着。
/// 进程崩溃时 Stop 可能一直为 0，所以不能只看时间戳。
pub fn is_active(stop_ft: u64, process_alive: bool) -> bool {
    stop_ft == 0 && process_alive
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct SensorLedgerRecord {
    ts: u64,
    event: String,
    usage: SensorUsage,
}

/// 传感器会话账本：只在出现新会话/状态变化时追加一行，避免每秒刷盘。
pub struct SensorLedger {
    dir: PathBuf,
    prev: HashMap<String, SensorUsage>,
    recent: Vec<SensorUsage>,
}

impl SensorLedger {
    pub fn new(dir: PathBuf) -> Self {
        let mut me = Self {
            dir,
            prev: HashMap::new(),
            recent: Vec::new(),
        };
        me.prune(crate::model::now_unix(), 14);
        me.load_recent();
        me
    }

    fn prune(&self, now: u64, keep_days: u64) {
        let oldest = (now / 86_400).saturating_sub(keep_days);
        let Ok(rd) = std::fs::read_dir(&self.dir) else {
            return;
        };
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            let Some(day) = name
                .strip_prefix("sensor-")
                .and_then(|s| s.strip_suffix(".jsonl"))
                .and_then(|s| s.parse::<u64>().ok())
            else {
                continue;
            };
            if day < oldest {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }

    fn load_recent(&mut self) {
        let Ok(rd) = std::fs::read_dir(&self.dir) else {
            return;
        };
        let mut files: Vec<PathBuf> = rd
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.file_name()
                    .map(|n| {
                        let n = n.to_string_lossy();
                        n.starts_with("sensor-") && n.ends_with(".jsonl")
                    })
                    .unwrap_or(false)
            })
            .collect();
        files.sort();
        for p in files {
            let Ok(text) = std::fs::read_to_string(&p) else {
                continue;
            };
            for line in text.lines() {
                let Ok(rec) = serde_json::from_str::<SensorLedgerRecord>(line) else {
                    continue;
                };
                self.prev.insert(rec.usage.key.clone(), rec.usage.clone());
                self.upsert_recent(&rec.usage);
            }
        }
    }

    fn upsert_recent(&mut self, usage: &SensorUsage) {
        if let Some(slot) = self.recent.iter_mut().find(|u| {
            u.key == usage.key && u.started_at == usage.started_at && u.kind == usage.kind
        }) {
            *slot = usage.clone();
        } else {
            self.recent.push(usage.clone());
        }
        self.recent.sort_by(|a, b| {
            b.active
                .cmp(&a.active)
                .then(b.started_at.cmp(&a.started_at))
        });
        self.recent.truncate(100);
    }

    fn append(&self, rec: &SensorLedgerRecord) {
        if std::fs::create_dir_all(&self.dir).is_err() {
            return;
        }
        let path = self.dir.join(format!("sensor-{}.jsonl", rec.ts / 86_400));
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
        {
            if let Ok(line) = serde_json::to_string(rec) {
                let _ = writeln!(f, "{line}");
            }
        }
    }

    /// 每个快照周期调用一次；返回供界面显示的最近历史会话（按开始时间倒序）。
    pub fn update(&mut self, now: u64, current: &[SensorUsage]) -> Vec<SensorUsage> {
        let mut seen = std::collections::HashSet::new();
        for u in current {
            seen.insert(u.key.clone());
            let prev = self.prev.get(&u.key);
            let event = match prev {
                None => Some(if u.active { "started" } else { "observed" }),
                Some(p) if p.started_at != u.started_at => {
                    Some(if u.active { "started" } else { "observed" })
                }
                Some(p) if !p.active && u.active => Some("started"),
                Some(p) if p.active && !u.active => Some("stopped"),
                Some(p) if p.stopped_at != u.stopped_at && !u.active => Some("stopped"),
                _ => None,
            };
            if let Some(event) = event {
                let rec = SensorLedgerRecord {
                    ts: now,
                    event: event.to_string(),
                    usage: u.clone(),
                };
                self.append(&rec);
                self.upsert_recent(u);
            }
            self.prev.insert(u.key.clone(), u.clone());
        }
        // 上一帧活跃、这一帧从注册表消失的会话，补一条 stop。
        let vanished: Vec<SensorUsage> = self
            .prev
            .iter()
            .filter(|(k, u)| u.active && !seen.contains(*k))
            .map(|(_, u)| u.clone())
            .collect();
        for mut u in vanished {
            u.active = false;
            u.stopped_at = Some(now);
            let rec = SensorLedgerRecord {
                ts: now,
                event: "stopped".to_string(),
                usage: u.clone(),
            };
            self.append(&rec);
            self.upsert_recent(&u);
            self.prev.remove(&u.key);
        }
        self.prev.retain(|k, _| seen.contains(k));
        self.recent.iter().take(50).cloned().collect()
    }
}

pub fn collect(snap: &Snapshot) -> (Vec<SensorUsage>, Vec<SensorDevice>) {
    let usage = win::collect_usage(snap);
    let devices = win::collect_devices();
    (usage, devices)
}

#[cfg(windows)]
mod win {
    use crate::i18n::tr;
    use super::{decode_path_key, filetime_to_unix, is_active};
    use crate::model::{SensorDevice, SensorKind, SensorUsage, Snapshot};
    use windows::core::{PCWSTR, PWSTR};
    use windows::Win32::Foundation::{LocalFree, ERROR_NO_MORE_ITEMS, ERROR_SUCCESS, HLOCAL};
    use windows::Win32::Security::Authorization::ConvertStringSidToSidW;
    use windows::Win32::Security::{LookupAccountSidW, PSID, SID_NAME_USE};
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };
    use windows::Win32::System::Registry::{
        RegCloseKey, RegEnumKeyExW, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_USERS, KEY_READ,
        KEY_WOW64_64KEY, REG_BINARY, REG_QWORD, REG_VALUE_TYPE,
    };
    use windows::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
        PROCESS_QUERY_LIMITED_INFORMATION,
    };

    struct RegKey(HKEY);
    impl Drop for RegKey {
        fn drop(&mut self) {
            let _ = unsafe { RegCloseKey(self.0) };
        }
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn open_key(root: HKEY, path: &str) -> Option<RegKey> {
        let w = wide(path);
        let mut h = HKEY::default();
        let err = unsafe {
            RegOpenKeyExW(
                root,
                PCWSTR(w.as_ptr()),
                None,
                KEY_READ | KEY_WOW64_64KEY,
                &mut h,
            )
        };
        (err == ERROR_SUCCESS).then_some(RegKey(h))
    }

    fn enum_subkeys(h: &RegKey) -> Vec<String> {
        let mut out = Vec::new();
        let mut idx = 0u32;
        loop {
            let mut buf = [0u16; 512];
            let mut len = buf.len() as u32;
            let err = unsafe {
                RegEnumKeyExW(
                    h.0,
                    idx,
                    Some(PWSTR(buf.as_mut_ptr())),
                    &mut len,
                    None,
                    None,
                    None,
                    None,
                )
            };
            if err == ERROR_NO_MORE_ITEMS || err != ERROR_SUCCESS {
                break;
            }
            out.push(String::from_utf16_lossy(&buf[..len as usize]));
            idx += 1;
            if idx > 4096 {
                break;
            }
        }
        out
    }

    fn query_u64(h: &RegKey, name: &str) -> Option<u64> {
        let wn = wide(name);
        let mut ty = REG_VALUE_TYPE::default();
        let mut data = [0u8; 8];
        let mut size = data.len() as u32;
        let err = unsafe {
            RegQueryValueExW(
                h.0,
                PCWSTR(wn.as_ptr()),
                None,
                Some(&mut ty),
                Some(data.as_mut_ptr()),
                Some(&mut size),
            )
        };
        if err != ERROR_SUCCESS || size != 8 {
            return None;
        }
        if ty != REG_QWORD && ty != REG_BINARY {
            return None;
        }
        let mut b = [0u8; 8];
        b.copy_from_slice(&data);
        Some(u64::from_le_bytes(b))
    }

    fn sid_to_user(sid: &str) -> String {
        let w = wide(sid);
        let mut psid = PSID::default();
        if unsafe { ConvertStringSidToSidW(PCWSTR(w.as_ptr()), &mut psid) }.is_err() {
            return sid.to_string();
        }
        let mut name = [0u16; 256];
        let mut name_len = name.len() as u32;
        let mut domain = [0u16; 256];
        let mut domain_len = domain.len() as u32;
        let mut kind = SID_NAME_USE(0);
        let ok = unsafe {
            LookupAccountSidW(
                None,
                psid,
                Some(PWSTR(name.as_mut_ptr())),
                &mut name_len,
                Some(PWSTR(domain.as_mut_ptr())),
                &mut domain_len,
                &mut kind,
            )
        }
        .is_ok();
        let _ = unsafe { LocalFree(Some(HLOCAL(psid.0))) };
        if !ok {
            return sid.to_string();
        }
        let n = String::from_utf16_lossy(&name[..name_len as usize]);
        let d = String::from_utf16_lossy(&domain[..domain_len as usize]);
        if d.is_empty() {
            n
        } else {
            format!("{d}\\{n}")
        }
    }

    /// 枚举当前活着的进程，按小写 exe 路径匹配返回 PID。
    fn live_pids_for_exe(exe: &str) -> Vec<i32> {
        if exe.is_empty() {
            return Vec::new();
        }
        let mut pids = Vec::new();
        let snap = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
        let Ok(snap) = snap else {
            return pids;
        };
        let mut pe = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut more = unsafe { Process32FirstW(snap, &mut pe) }.is_ok();
        while more {
            let pid = pe.th32ProcessID;
            if pid != 0 {
                if let Ok(proc) =
                    unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }
                {
                    let mut buf = [0u16; 1024];
                    let mut len = buf.len() as u32;
                    if unsafe {
                        QueryFullProcessImageNameW(
                            proc,
                            PROCESS_NAME_WIN32,
                            PWSTR(buf.as_mut_ptr()),
                            &mut len,
                        )
                    }
                    .is_ok()
                    {
                        let path = String::from_utf16_lossy(&buf[..len as usize]);
                        if path.eq_ignore_ascii_case(exe) {
                            pids.push(pid as i32);
                        }
                    }
                    let _ = unsafe { windows::Win32::Foundation::CloseHandle(proc) };
                }
            }
            pe.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
            more = unsafe { Process32NextW(snap, &mut pe) }.is_ok();
        }
        let _ = unsafe { windows::Win32::Foundation::CloseHandle(snap) };
        pids
    }

    fn usage_from_key(
        kind: SensorKind,
        user: &str,
        app_key: &str,
        exe: String,
        key_handle: &RegKey,
        snap: &Snapshot,
    ) -> Option<SensorUsage> {
        let start_ft = query_u64(key_handle, "LastUsedTimeStart")?;
        if start_ft == 0 {
            return None;
        }
        let stop_ft = query_u64(key_handle, "LastUsedTimeStop").unwrap_or(0);
        let started_at = filetime_to_unix(start_ft)?;
        let stopped_at = filetime_to_unix(stop_ft);

        let (mut app_name, mut publisher, mut pids) = (String::new(), String::new(), Vec::new());
        if let Some(a) = snap
            .apps
            .iter()
            .find(|a| !exe.is_empty() && a.exe.eq_ignore_ascii_case(&exe))
        {
            app_name = a.name.clone();
            publisher = a.vendor.clone();
        }
        if !exe.is_empty() {
            pids = live_pids_for_exe(&exe);
        }
        if app_name.is_empty() {
            if !exe.is_empty() {
                app_name = exe
                    .rsplit(['\\', '/'])
                    .next()
                    .unwrap_or(&exe)
                    .trim_end_matches(".exe")
                    .to_string();
            } else {
                app_name = app_key.to_string();
            }
        }
        if publisher.is_empty() && !exe.is_empty() {
            publisher = crate::platform::windows::vendor_of(&exe);
        }
        let alive = !pids.is_empty();
        let active = if exe.is_empty() {
            stop_ft == 0
        } else {
            is_active(stop_ft, alive)
        };
        let stopped_at = if !active && stop_ft == 0 && !exe.is_empty() {
            // 进程已经不在了但 Stop 还是 0：按残留处理，不让界面永久显示“使用中”。
            Some(started_at)
        } else {
            stopped_at
        };
        let key = format!(
            "{:?}|{}|{}",
            kind,
            if exe.is_empty() { app_key } else { &exe },
            user.to_ascii_lowercase()
        );
        Some(SensorUsage {
            kind,
            app_name,
            exe,
            publisher,
            user: user.to_string(),
            pid: pids.first().copied(),
            active,
            started_at,
            stopped_at,
            source: "registry".into(),
            key,
        })
    }

    pub fn collect_usage(snap: &Snapshot) -> Vec<SensorUsage> {
        use std::collections::HashSet;

        const CAPS: &[(SensorKind, &str)] = &[
            (SensorKind::Camera, "webcam"),
            (SensorKind::Microphone, "microphone"),
            (SensorKind::Location, "location"),
        ];
        let mut out = Vec::new();
        let Some(users) = open_key(HKEY_USERS, "") else {
            return out;
        };
        for sid in enum_subkeys(&users) {
            if !sid.starts_with("S-") {
                continue;
            }
            let user = sid_to_user(&sid);
            for &(kind, cap) in CAPS {
                let path = format!(
                    "{sid}\\Software\\Microsoft\\Windows\\CurrentVersion\\CapabilityAccessManager\\ConsentStore\\{cap}"
                );
                let Some(cap_key) = open_key(HKEY_USERS, &path) else {
                    continue;
                };
                for sub in enum_subkeys(&cap_key) {
                    if sub == "NonPackaged" {
                        let Some(base) = open_key(HKEY_USERS, &format!("{path}\\NonPackaged"))
                        else {
                            continue;
                        };
                        for enc in enum_subkeys(&base) {
                            let Some(entry) =
                                open_key(HKEY_USERS, &format!("{path}\\NonPackaged\\{enc}"))
                            else {
                                continue;
                            };
                            let exe = decode_path_key(&enc);
                            if let Some(u) = usage_from_key(kind, &user, "", exe, &entry, snap) {
                                out.push(u);
                            }
                        }
                    } else {
                        let Some(entry) = open_key(HKEY_USERS, &format!("{path}\\{sub}")) else {
                            continue;
                        };
                        if let Some(u) =
                            usage_from_key(kind, &user, &sub, String::new(), &entry, snap)
                        {
                            out.push(u);
                        }
                    }
                }
            }
        }
        // 同一条记录可能因多用户/重复键出现；按 key 去重，保留开始时间更新的一条。
        out.sort_by(|a, b| {
            b.active
                .cmp(&a.active)
                .then(b.started_at.cmp(&a.started_at))
        });
        let mut seen = HashSet::new();
        out.retain(|u| seen.insert(u.key.clone()));
        out
    }

    pub fn collect_devices() -> Vec<SensorDevice> {
        let accel = accelerometer_present();
        vec![
            SensorDevice {
                kind: SensorKind::Accelerometer,
                present: accel,
                name: if accel {
                    tr("加速度传感器", "Accelerometer").into()
                } else {
                    tr("未检测到加速度传感器", "No accelerometer detected").into()
                },
            },
            SensorDevice {
                kind: SensorKind::Location,
                present: true,
                name: tr("Windows 位置服务（可能是 Wi-Fi/IP 定位）", "Windows Location Service (may be Wi-Fi/IP based)").into(),
            },
        ]
    }

    fn accelerometer_present() -> bool {
        use windows::Devices::Sensors::Accelerometer;
        use windows::Win32::System::WinRT::{RoInitialize, RO_INIT_MULTITHREADED};
        unsafe {
            let _ = RoInitialize(RO_INIT_MULTITHREADED);
        }
        Accelerometer::GetDefault().is_ok()
    }
}

/// 供 platform 在无法命中已知厂商表时复用；避免两个模块各自维护一份公司名逻辑。
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_nonpackaged_key() {
        assert_eq!(
            decode_path_key("C:#Program Files#Example#helper.exe"),
            r"C:\Program Files\Example\helper.exe"
        );
        assert_eq!(decode_path_key("no_separator"), "no_separator");
    }

    #[test]
    fn converts_filetime_to_unix() {
        assert_eq!(filetime_to_unix(0), None);
        // 2026-01-01T00:00:00Z = 1767225600
        let ft = (1_767_225_600u64 + 11_644_473_600) * 10_000_000;
        assert_eq!(filetime_to_unix(ft), Some(1_767_225_600));
    }

    #[test]
    fn active_requires_zero_stop_and_live_process() {
        assert!(is_active(0, true));
        assert!(!is_active(0, false), "崩溃残留不能永久显示使用中");
        assert!(!is_active(123, true), "Stop 非 0 说明已结束");
        assert!(!is_active(123, false));
    }

    fn sample_usage(active: bool, started_at: u64) -> SensorUsage {
        SensorUsage {
            kind: crate::model::SensorKind::Microphone,
            app_name: "demo".into(),
            exe: r"C:\demo\demo.exe".into(),
            publisher: "Demo".into(),
            user: "U".into(),
            pid: Some(1),
            active,
            started_at,
            stopped_at: if active { None } else { Some(started_at + 5) },
            source: "test".into(),
            key: "Microphone|demo".into(),
        }
    }

    #[test]
    fn ledger_records_start_and_stop_without_spamming() {
        let dir = std::env::temp_dir().join(format!("skynet-sensor-ledger-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut l = SensorLedger::new(dir.clone());
        let active = sample_usage(true, 1000);
        l.update(1000, std::slice::from_ref(&active));
        l.update(1001, std::slice::from_ref(&active));
        let stopped = sample_usage(false, 1000);
        let hist = l.update(1002, &[stopped]);
        assert!(!hist.is_empty());
        assert!(!hist[0].active);
        let day = 1000 / 86_400;
        let text = std::fs::read_to_string(dir.join(format!("sensor-{day}.jsonl"))).unwrap();
        let lines: Vec<_> = text.lines().collect();
        assert_eq!(
            lines.len(),
            2,
            "只应有 started + stopped，不应每秒写：{text}"
        );
        assert!(lines[0].contains("started"));
        assert!(lines[1].contains("stopped"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
