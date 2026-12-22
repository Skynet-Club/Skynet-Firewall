//! 采集端与界面之间流动的数据。Windows 版只保留 NDJSON 协议需要的字段。

use crate::i18n::tr;
use serde::{Deserialize, Serialize};

/// 安全级别。协议保留，这一版固定 `Low`。
///
/// 自动入站端口防护属于策略层，还没实现；界面也不显示档位滑块。
/// 应用级的 WFP 按应用拦截不受影响。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SecurityLevel {
    Low,
    #[default]
    Medium,
    High,
}

impl SecurityLevel {
    pub fn label(self) -> &'static str {
        match self {
            SecurityLevel::Low => tr("低", "Low"),
            SecurityLevel::Medium => tr("中", "Medium"),
            SecurityLevel::High => tr("高", "High"),
        }
    }

    /// 底栏切换时显示在左侧的一句说明（要短，底栏只有一行）。
    pub fn desc(self) -> &'static str {
        match self {
            SecurityLevel::Low => tr("低 · 只观测，不自动挡任何东西", "Low · observe only, nothing blocked automatically"),
            SecurityLevel::Medium => tr("中 · 挡掉 RDP / VNC / Telnet / SMB 等 11 个端口的入站新连接", "Medium · blocks inbound new connections on 11 ports incl. RDP / VNC / Telnet / SMB"),
            SecurityLevel::High => {
                tr("高 · 再加 3306 / 5432 / 6379 / 11211 / 9200 等 10 个库与管理端口（仅外部）", "High · plus 10 database/admin ports like 3306 / 5432 / 6379 / 11211 / 9200 (external only)")
            }
        }
    }
}

/// 一条网络连接。
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Conn {
    pub proto: String,
    /// 本端地址。Windows 的 `SetTcpEntry` 断连接需要它；Linux 版留空。
    #[serde(default)]
    pub local_addr: String,
    pub local_port: u16,
    pub peer: String,
    pub state: String,
    pub listen: bool,
    pub up_bps: f64,
    pub down_bps: f64,
    /// 这条连接累计发/收的字节（内核 bytes_acked / bytes_received）。
    /// 速率是差分，这两个是绝对值——校准和对账都靠它。
    #[serde(default)]
    pub sent: u64,
    #[serde(default)]
    pub recv: u64,
    /// 对端的域名（TLS SNI 或 DNS 答案）。抓不到就是空串——界面照实显示 IP，
    /// 不拿 PTR 反查出来的路人名字冒充。
    #[serde(default)]
    pub domain: String,
}

/// 这一行是用户应用、Windows 服务，还是系统核心进程。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AppKind {
    #[default]
    App,
    Service,
    System,
}

impl AppKind {
    pub fn label(self) -> &'static str {
        match self {
            AppKind::App => tr("应用", "App"),
            AppKind::Service => tr("服务", "Service"),
            AppKind::System => tr("系统", "System"),
        }
    }
}

/// 本服务动态 WFP 会话中的规则状态；不代表其它防火墙或既有连接的状态。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuleState {
    /// 拦截意图已保存到 rules.json（与 Snapshot.rule_count 同口径）。
    pub desired: bool,
    /// 本会话已提交四条 ALE 过滤器。释放或解除成功后为 false。
    pub effective: bool,
    /// 此规则最近的生效/解除错误（成功后清除）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// 一个应用（按可执行文件 + 用户归并，多进程算同一个应用）。
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct AppNet {
    /// 稳定标识：exe 路径 + uid。开关状态按它记。
    pub key: String,
    pub name: String,
    pub exe: String,
    /// 用户应用 / Windows 服务 / 系统核心进程。
    #[serde(default)]
    pub kind: AppKind,
    pub vendor: String,
    pub uid: u32,
    pub user: String,
    /// 是否当前用户开的。false = 别的用户/系统服务。
    pub mine: bool,
    pub pids: Vec<i32>,
    pub conns: usize,
    pub listen_ports: Vec<u16>,
    pub up_bps: f64,
    pub down_bps: f64,
    pub total_up: u64,
    pub total_down: u64,
    /// 本采样周期（约 1 秒）新建的对外连接数。Windows 第一版没有 ETW
    /// 事件源，恒为 0；界面保留这一列，后续接入时不用改协议。
    #[serde(default)]
    pub connects_per_sec: u64,
    /// 新服务中与 rule_state.effective 一致；旧服务可能仍只上报保存的意图。
    pub blocked: bool,
    /// 旧服务不填时为 None；新版采集后端为应用行显式填入状态。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rule_state: Option<RuleState>,
    /// 谁拉起的这个应用（通常是 agent 或终端）。空 = 祖先链上没有有意义的东西，
    /// 界面就不显示这一行，不编一个假来源。
    #[serde(default)]
    pub session: String,
    /// 这个应用正在跟哪些域名说话（去重，最多 8 个；抓不到就是空）。
    #[serde(default)]
    pub domains: Vec<String>,
    /// 详情面板用，最多前 30 条。
    pub conn_list: Vec<Conn>,
}

impl AppNet {
    pub(crate) fn set_rule_state(&mut self, state: RuleState) {
        self.blocked = state.effective;
        self.rule_state = Some(state);
    }

    pub fn bps(&self) -> f64 {
        self.up_bps + self.down_bps
    }
}

/// 传感器类型
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SensorKind {
    #[default]
    Camera,
    Microphone,
    Location,
    Accelerometer,
}

impl SensorKind {
    pub fn label(self) -> &'static str {
        match self {
            SensorKind::Camera => tr("摄像头", "Camera"),
            SensorKind::Microphone => tr("麦克风", "Microphone"),
            SensorKind::Location => tr("位置服务", "Location"),
            SensorKind::Accelerometer => tr("加速度传感器", "Accelerometer"),
        }
    }
}

/// 一次敏感能力使用记录（来自 ConsentStore；只保留最近一次会话）
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct SensorUsage {
    pub kind: SensorKind,
    /// 应用显示名（优先从当前进程表/文件版本信息取）
    pub app_name: String,
    pub exe: String,
    pub publisher: String,
    pub user: String,
    /// 当前匹配到的进程（多进程时取第一个）
    #[serde(default)]
    pub pid: Option<i32>,
    pub active: bool,
    pub started_at: u64,
    #[serde(default)]
    pub stopped_at: Option<u64>,
    /// "registry" | "etw"
    #[serde(default)]
    pub source: String,
    /// 稳定键，便于界面排序/去重
    #[serde(default)]
    pub key: String,
}

/// 上传授权弹窗（0.5.0）
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ConsentPrompt {
    pub id: u64,
    pub app_key: String,
    pub app_name: String,
    pub exe: String,
    pub publisher: String,
    pub user: String,
    pub pids: Vec<i32>,
    pub remote: String,
    pub bytes_up: u64,
    pub bytes_down: u64,
    pub duration_secs: u64,
    pub reason: String,
}

/// 本机传感器设备存在性
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct SensorDevice {
    pub kind: SensorKind,
    pub present: bool,
    #[serde(default)]
    pub name: String,
}

/// helper 每秒发一份。
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Snapshot {
    pub ts: u64,
    /// 采集器是否拿到了特权（false 时只看得见自己用户的进程）。
    pub privileged: bool,
    pub apps: Vec<AppNet>,
    /// 采集出错时告诉界面上的人，而不是静默显示 0。
    pub error: Option<String>,
    /// 高危端口防护是否开着
    #[serde(default)]
    pub security_level: SecurityLevel,
    /// 用户设的拦截规则总数（含应用当前没开着的）。界面统计用它，
    /// 而不是「当前生效的条数」——后者会随应用开关而跳动。
    #[serde(default)]
    pub rule_count: usize,
    /// 最近一次拦截操作的结果（成功也报一句）。helper 是管理员，
    /// 它失败的原因界面看不到，必须走这条通道回传，否则用户点了没反应。
    pub notice: Option<String>,
    /// 传感器最近使用记录（0.4.0 起；旧服务不填时为默认空）
    #[serde(default)]
    pub sensors: Vec<SensorUsage>,
    /// 传感器设备清单
    #[serde(default)]
    pub sensor_devices: Vec<SensorDevice>,
    /// 传感器历史会话（本机服务自己维护的账本摘要，按开始时间倒序）
    #[serde(default)]
    pub sensor_history: Vec<SensorUsage>,
    /// 待处理的上传授权弹窗
    #[serde(default)]
    pub consent: Option<ConsentPrompt>,
    /// 已记住的上传授权规则（来自 privacy_rules.json）
    #[serde(default)]
    pub privacy_rules: Vec<PrivacyRule>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct PrivacyRule {
    pub app: String,
    pub allow: bool,
}

/// 界面 → helper 的命令。
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Cmd {
    /// 阻断该应用的所有出站流量。
    Block { key: String },
    /// 解除阻断。
    Unblock { key: String },
    /// 向该应用的进程发送 SIGTERM（关进程）。不可逆，界面侧带二次确认。
    /// `exe` 是发信号前用来核对进程身份的可执行路径：pid 会复用，
    /// 不核对就可能打死一个刚好占用了同一个 pid 的无关进程。
    Kill { key: String, exe: String },
    /// 切换安全级别（决定 input 链上挡哪一批端口）。
    SetLevel { level: SecurityLevel },
    /// 回答上传授权弹窗：true=允许，false=拦截（否）。
    ConsentDecision { id: u64, allow: bool },
    /// 设置/撤销已记住的上传授权规则：Some(true)=允许，Some(false)=拦截，None=撤销。
    PrivacySet { app: String, allow: Option<bool> },
    /// 摘掉当前生效的防火墙规则（保留用户意图）。GUI 关闭时发。
    Release,
    /// 退出。
    Quit,
}

/// 一个应用最近 60 秒的新建连接滚动窗口。Windows 第一版没有短连接事件源，
/// 这里恒为 0；保留结构是为了界面「新建连接」一列在后续接 ETW 时不用改。
#[derive(Default)]
pub struct ConnRing {
    slots: std::collections::VecDeque<u64>,
}

impl ConnRing {
    pub fn push(&mut self, n: u64) -> u64 {
        self.slots.push_back(n);
        // 2Hz 采样下保留 120 个点，仍然覆盖一分钟。
        while self.slots.len() > 120 {
            self.slots.pop_front();
        }
        self.slots.iter().sum()
    }

    pub fn sum(&self) -> u64 {
        self.slots.iter().sum()
    }
}

#[cfg(test)]
mod conn_ring_tests {
    use super::ConnRing;

    #[test]
    fn ring_keeps_one_minute_at_2hz_and_rolls() {
        let mut r = ConnRing::default();
        assert_eq!(r.push(4), 4);
        assert_eq!(r.push(0), 4);
        for i in 0..130 {
            r.push(i % 2);
        }
        assert_eq!(r.slots.len(), 120);
        assert!(r.sum() >= 1);
    }
}

pub fn now_unix() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// 人读的速率。数值与单位分开返回，界面按定宽列排版，避免数字变长时列跳动。
/// 人读速率。按 1000 进位（不按 1024）：1020 KB/s 会显示成 1.02 MB/s，
/// 少一位数字就不会撑破定宽列。
pub fn human_rate(bps: f64) -> (String, &'static str) {
    const K: f64 = 1000.0;
    if bps < K {
        (format!("{bps:.0}"), "B/s")
    } else if bps < K * K {
        (format!("{:.1}", bps / K), "KB/s")
    } else if bps < K * K * K {
        (format!("{:.2}", bps / (K * K)), "MB/s")
    } else {
        (format!("{:.2}", bps / (K * K * K)), "GB/s")
    }
}

/// 累计字节。进位用 1000 跟 human_rate 保持一致——同一个界面上两套进位基
/// （一个 1000 一个 1024）会让人对不上账。
pub fn human_bytes(b: u64) -> String {
    const U: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut v = b as f64;
    let mut i = 0;
    while v >= 1000.0 && i < U.len() - 1 {
        v /= 1000.0;
        i += 1;
    }
    if i == 0 {
        format!("{v:.0} {}", U[i])
    } else {
        format!("{v:.1} {}", U[i])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rule_state_roundtrips_and_legacy_rows_still_decode() {
        let mut row = serde_json::to_value(AppNet::default()).unwrap();
        assert!(row.get("rule_state").is_none());
        assert!(
            !serde_json::from_value::<AppNet>(row.clone())
                .unwrap()
                .blocked
        );
        row["rule_state"] = serde_json::json!({
            "desired": true, "effective": false, "error": "WFP unavailable"
        });
        let decoded = serde_json::from_value::<AppNet>(row.clone()).unwrap();
        assert_eq!(serde_json::to_value(decoded).unwrap(), row);
    }

    #[test]
    fn rate_switches_unit_at_1000() {
        assert_eq!(human_rate(999.0).1, "B/s");
        assert_eq!(human_rate(1000.0).1, "KB/s");
        assert_eq!(human_rate(1_000_000.0).1, "MB/s");
        // 最长的字符串也不能超出一列："999.99 MB/s" 11 字符
        let (v, u) = human_rate(999_990_000.0);
        assert!(format!("{v} {u}").chars().count() <= 11);
    }

    /// 级别按小写序列化：写进 rules.json 的必须是 "low"/"medium"/"high"，
    /// 界面的命令也是同一个词，两边不会各说一套。
    #[test]
    fn security_level_serializes_lowercase() {
        assert_eq!(
            serde_json::to_string(&SecurityLevel::Low).unwrap(),
            "\"low\""
        );
        assert_eq!(
            serde_json::to_string(&SecurityLevel::Medium).unwrap(),
            "\"medium\""
        );
        assert_eq!(
            serde_json::to_string(&SecurityLevel::High).unwrap(),
            "\"high\""
        );
        let c = Cmd::SetLevel {
            level: SecurityLevel::High,
        };
        assert_eq!(
            serde_json::to_string(&c).unwrap(),
            r#"{"type":"set_level","level":"high"}"#
        );
        // 缺字段的快照也要读得出来（老 helper 发的 payload）
        let snap: Snapshot =
            serde_json::from_str(r#"{"ts":1,"privileged":false,"apps":[]}"#).unwrap();
        assert_eq!(snap.security_level, SecurityLevel::Medium, "缺省是中");
    }

    #[test]
    fn cmd_roundtrips_as_tagged_json() {
        let s = serde_json::to_string(&Cmd::Block { key: "k".into() }).unwrap();
        assert_eq!(s, r#"{"type":"block","key":"k"}"#);
        match serde_json::from_str::<Cmd>(&s).unwrap() {
            Cmd::Block { key } => assert_eq!(key, "k"),
            _ => panic!("wrong variant"),
        }
        let s = serde_json::to_string(&Cmd::Release).unwrap();
        assert_eq!(s, r#"{"type":"release"}"#);
    }
}
