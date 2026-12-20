//! QA 演示数据：照抄 `SkynetFirewall-UI-Demo.html` 里的假数据，
//! 让界面在「没有 fwservice」的情况下也能渲染出和 Demo 一模一样的画面，
//! 用来做像素级对齐截图。
//!
//! 只在 `FWMON_DEMO=1` 时启用，正常发布路径完全不碰。

use crate::model::{AppKind, AppNet, Conn, ConsentPrompt, PrivacyRule, SensorKind, SensorUsage, Snapshot};

/// 一个应用行。字段对应 Demo 里 apps 数组的一条。
struct D {
    kind: AppKind,
    name: &'static str,
    vendor: &'static str,
    user: &'static str,
    exe: &'static str,
    pid: i32,
    ports: &'static [u16],
    up_bps: f64,
    down_bps: f64,
    blocked: bool,
}

/// 一条连接的展示数据：本地端口、对端、状态、上行/下行速率（B/s）。
struct DC {
    proto: &'static str,
    local_port: u16,
    peer: &'static str,
    state: &'static str,
    up_bps: f64,
    down_bps: f64,
}

fn kb(v: f64) -> f64 {
    v * 1000.0
}

fn app(d: &D) -> AppNet {
    let key = format!("{}#{}", d.exe, d.user);
    AppNet {
        key,
        name: d.name.to_string(),
        exe: d.exe.to_string(),
        kind: d.kind,
        vendor: d.vendor.to_string(),
        uid: 1000,
        user: d.user.to_string(),
        mine: d.user == "Skynet.Club",
        pids: vec![d.pid],
        conns: 0,
        listen_ports: d.ports.to_vec(),
        up_bps: d.up_bps,
        down_bps: d.down_bps,
        total_up: d.up_bps as u64,
        total_down: d.down_bps as u64,
        connects_per_sec: 0,
        blocked: d.blocked,
        session: String::new(),
        domains: vec![],
        conn_list: vec![],
    }
}

fn conn(dc: &DC) -> Conn {
    Conn {
        proto: dc.proto.to_string(),
        local_addr: String::new(),
        local_port: dc.local_port,
        peer: dc.peer.to_string(),
        state: dc.state.to_string(),
        listen: dc.state == "LISTEN" || dc.state == "UNCONN",
        up_bps: dc.up_bps,
        down_bps: dc.down_bps,
        sent: 0,
        recv: 0,
        domain: String::new(),
    }
}

/// 跟 Demo `sampleConns` 一致的连接表。
fn conns_for(name: &str) -> Vec<Conn> {
    match name {
        "chrome.exe" => vec![
            conn(&DC { proto: "tcp", local_port: 443, peer: "142.250.72.14:443", state: "ESTAB", up_bps: kb(12.4), down_bps: kb(86.2) }),
            conn(&DC { proto: "tcp", local_port: 443, peer: "142.250.72.46:443", state: "ESTAB", up_bps: 0.0, down_bps: kb(2.1) }),
            conn(&DC { proto: "tcp", local_port: 5353, peer: "224.0.0.251:5353", state: "MCAST", up_bps: 0.0, down_bps: 0.0 }),
            conn(&DC { proto: "udp", local_port: 5353, peer: "224.0.0.251:5353", state: "UNCONN", up_bps: 0.0, down_bps: 0.0 }),
        ],
        "某输入法云组件.exe" => vec![
            conn(&DC { proto: "tcp", local_port: 443, peer: "203.0.113.10:443", state: "ESTAB", up_bps: kb(1.2), down_bps: 80.0 }),
            conn(&DC { proto: "tcp", local_port: 443, peer: "203.0.113.11:443", state: "CLOSE-WAIT", up_bps: 0.0, down_bps: 0.0 }),
        ],
        "Weixin.exe" => vec![
            conn(&DC { proto: "tcp", local_port: 14013, peer: "0.0.0.0:*", state: "LISTEN", up_bps: 0.0, down_bps: 0.0 }),
            conn(&DC { proto: "tcp", local_port: 54298, peer: "220.196.139.176:80", state: "ESTAB", up_bps: kb(1.2), down_bps: kb(2.4) }),
        ],
        "python.exe" => vec![
            conn(&DC { proto: "tcp", local_port: 8787, peer: "127.0.0.1:8787", state: "LISTEN", up_bps: 0.0, down_bps: 0.0 }),
            conn(&DC { proto: "tcp", local_port: 54559, peer: "140.207.56.23:443", state: "ESTAB", up_bps: 2.0, down_bps: 2.0 }),
        ],
        "Feishu.exe" => vec![
            conn(&DC { proto: "tcp", local_port: 50225, peer: "0.0.0.0:*", state: "LISTEN", up_bps: 0.0, down_bps: 0.0 }),
            conn(&DC { proto: "tcp", local_port: 51960, peer: "125.39.61.101:443", state: "ESTAB", up_bps: kb(10.8), down_bps: kb(10.8) }),
            conn(&DC { proto: "udp", local_port: 62554, peer: "0.0.0.0:*", state: "UNCONN", up_bps: 0.0, down_bps: 0.0 }),
        ],
        "spoolsv.exe" => vec![
            conn(&DC { proto: "tcp", local_port: 49668, peer: "0.0.0.0:*", state: "LISTEN", up_bps: 0.0, down_bps: 0.0 }),
        ],
        "svchost.exe" => vec![
            conn(&DC { proto: "tcp", local_port: 135, peer: "0.0.0.0:*", state: "LISTEN", up_bps: 0.0, down_bps: 0.0 }),
            conn(&DC { proto: "tcp", local_port: 5040, peer: "0.0.0.0:*", state: "LISTEN", up_bps: 0.0, down_bps: 0.0 }),
            conn(&DC { proto: "udp", local_port: 1900, peer: "0.0.0.0:*", state: "UNCONN", up_bps: 0.0, down_bps: 0.0 }),
        ],
        _ => vec![],
    }
}

/// Demo 里每个应用的 16 点心电波形（值放大 100 倍变成 bps 量级，形状不变）。
pub fn app_wave(name: &str) -> Option<Vec<f64>> {
    let wave: &[f64] = match name {
        "chrome.exe" => &[10.0, 18.0, 14.0, 26.0, 20.0, 34.0, 42.0, 31.0, 22.0, 36.0, 48.0, 35.0, 28.0, 40.0, 30.0, 22.0],
        "某输入法云组件.exe" => &[12.0, 15.0, 18.0, 17.0, 14.0, 19.0, 22.0, 21.0, 17.0, 16.0, 20.0, 17.0, 15.0, 14.0, 16.0, 12.0],
        "Weixin.exe" => &[18.0, 20.0, 28.0, 30.0, 34.0, 29.0, 24.0, 30.0, 38.0, 35.0, 30.0, 26.0, 28.0, 32.0, 30.0, 26.0],
        "python.exe" => &[0.0, 0.0, 4.0, 2.0, 0.0, 0.0, 6.0, 3.0, 0.0, 0.0, 2.0, 4.0, 0.0, 0.0, 2.0, 0.0],
        "Feishu.exe" => &[20.0, 22.0, 30.0, 34.0, 29.0, 32.0, 40.0, 36.0, 30.0, 28.0, 34.0, 31.0, 25.0, 28.0, 31.0, 29.0],
        "TIM.exe" => &[0.0, 0.0, 0.0, 2.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
        "wps.exe" => &[0.0, 0.0, 0.0, 2.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
        "360safe.exe" => &[0.0, 0.0, 0.0, 0.0, 2.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
        "spoolsv.exe" => &[0.0; 16],
        "svchost.exe" => &[2.0, 1.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0],
        _ => return None,
    };
    Some(wave.iter().map(|v| v * 100.0).collect())
}

/// 全机总览波形（来自 HTML 里 traffic-card 的两条 polyline，形状照搬）。
/// 末点放大到 Demo 表头的「↑ 12.4 KB/s / ↓ 86.2 KB/s」。
pub fn total_wave() -> (Vec<f64>, Vec<f64>) {
    let up_h = [20.0, 22.0, 21.0, 24.0, 26.0, 23.0, 28.0, 26.0, 32.0, 34.0, 76.0, 42.0, 28.0, 30.0, 25.0, 28.0];
    let down_h = [14.0, 15.0, 14.0, 17.0, 15.0, 19.0, 16.0, 20.0, 48.0, 22.0, 17.0, 19.0, 16.0, 18.0, 17.0, 15.0];
    let up = up_h.iter().map(|v| v * (12_400.0 / 28.0)).collect();
    let down = down_h.iter().map(|v| v * (86_200.0 / 15.0)).collect();
    (up, down)
}

/// 构造一份和 Demo 一致的快照。
pub fn demo_snapshot() -> Snapshot {
    let apps_data = [
        D { kind: AppKind::App, name: "chrome.exe", vendor: "Google", user: "Skynet.Club", exe: "C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe", pid: 10032, ports: &[443], up_bps: kb(12.4), down_bps: kb(86.2), blocked: false },
        D { kind: AppKind::App, name: "某输入法云组件.exe", vendor: "Example IME Ltd.", user: "Skynet.Club", exe: "C:\\Program Files\\ExampleIME\\cloud\\helper_cloud.exe", pid: 1234, ports: &[443], up_bps: kb(3.1), down_bps: kb(0.08), blocked: true },
        D { kind: AppKind::App, name: "Weixin.exe", vendor: "腾讯", user: "Skynet.Club", exe: "D:\\Programs\\Weixin\\Weixin.exe", pid: 12676, ports: &[14013, 14014, 14015, 14016, 14017], up_bps: kb(1.2), down_bps: kb(2.4), blocked: false },
        D { kind: AppKind::App, name: "python.exe", vendor: "Python Software", user: "Skynet.Club", exe: "C:\\Users\\Skynet.Club\\AppData\\Roaming\\uv\\python\\python.exe", pid: 11352, ports: &[8787], up_bps: 2.0, down_bps: 2.0, blocked: false },
        D { kind: AppKind::App, name: "Feishu.exe", vendor: "字节跳动", user: "Skynet.Club", exe: "D:\\Programs\\Feishu\\app\\Feishu.exe", pid: 3544, ports: &[50225], up_bps: kb(10.8), down_bps: kb(10.8), blocked: false },
        D { kind: AppKind::App, name: "TIM.exe", vendor: "腾讯", user: "Skynet.Club", exe: "C:\\Program Files\\TIM\\TIM.exe", pid: 7712, ports: &[], up_bps: 0.0, down_bps: 0.0, blocked: false },
        D { kind: AppKind::App, name: "wps.exe", vendor: "金山办公", user: "Skynet.Club", exe: "C:\\Program Files\\Kingsoft\\WPS Office\\wps.exe", pid: 9048, ports: &[], up_bps: 0.0, down_bps: 0.0, blocked: false },
        D { kind: AppKind::App, name: "360safe.exe", vendor: "奇虎360", user: "Skynet.Club", exe: "C:\\Program Files (x86)\\360\\360Safe\\360safe.exe", pid: 6204, ports: &[], up_bps: 0.0, down_bps: 0.0, blocked: false },
        D { kind: AppKind::Service, name: "spoolsv.exe", vendor: "Microsoft", user: "SYSTEM", exe: "C:\\Windows\\System32\\spoolsv.exe", pid: 4800, ports: &[49668], up_bps: 0.0, down_bps: 0.0, blocked: false },
        D { kind: AppKind::System, name: "svchost.exe", vendor: "Microsoft", user: "SYSTEM", exe: "C:\\Windows\\System32\\svchost.exe", pid: 1756, ports: &[135, 5040], up_bps: 0.0, down_bps: 0.0, blocked: false },
    ];

    let mut apps: Vec<AppNet> = apps_data.iter().map(app).collect();
    for a in &mut apps {
        a.conn_list = conns_for(&a.name);
        a.conns = a.conn_list.len();
    }

    let sensors = vec![
        SensorUsage {
            kind: SensorKind::Microphone,
            app_name: "Weixin.exe".into(),
            exe: "D:\\Programs\\Weixin\\Weixin.exe".into(),
            publisher: "腾讯".into(),
            user: "SKYNET-CLUB\\Skynet.Club".into(),
            pid: Some(12676),
            active: true,
            started_at: 0,
            stopped_at: None,
            source: "registry".into(),
            key: "weixin-mic".into(),
        },
        SensorUsage {
            kind: SensorKind::Camera,
            app_name: "Weixin.exe".into(),
            exe: "D:\\Programs\\Weixin\\Weixin.exe".into(),
            publisher: "腾讯".into(),
            user: "SKYNET-CLUB\\Skynet.Club".into(),
            pid: Some(12676),
            active: true,
            started_at: 0,
            stopped_at: None,
            source: "registry".into(),
            key: "weixin-cam".into(),
        },
        SensorUsage {
            kind: SensorKind::Microphone,
            app_name: "Feishu.exe".into(),
            exe: "D:\\Programs\\Feishu\\app\\Feishu.exe".into(),
            publisher: "字节跳动".into(),
            user: "SKYNET-CLUB\\Skynet.Club".into(),
            pid: Some(8840),
            active: true,
            started_at: 0,
            stopped_at: None,
            source: "registry".into(),
            key: "feishu-mic".into(),
        },
        SensorUsage {
            kind: SensorKind::Location,
            app_name: "chrome.exe".into(),
            exe: "C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe".into(),
            publisher: "Google".into(),
            user: "SKYNET-CLUB\\Skynet.Club".into(),
            pid: Some(10032),
            active: true,
            started_at: 0,
            stopped_at: None,
            source: "registry".into(),
            key: "chrome-loc".into(),
        },
        SensorUsage {
            kind: SensorKind::Accelerometer,
            app_name: "python.exe".into(),
            exe: "C:\\Users\\Skynet.Club\\AppData\\Roaming\\uv\\python\\python.exe".into(),
            publisher: "Python Software".into(),
            user: "SKYNET-CLUB\\Skynet.Club".into(),
            pid: Some(11352),
            active: true,
            started_at: 0,
            stopped_at: None,
            source: "registry".into(),
            key: "python-acc".into(),
        },
    ];

    let consent = Some(ConsentPrompt {
        id: 1,
        app_key: "ime".into(),
        app_name: "某输入法云组件".into(),
        exe: "helper_cloud.exe".into(),
        publisher: "Example IME Ltd.".into(),
        user: "SKYNET-CLUB\\Skynet.Club".into(),
        pids: vec![1234],
        remote: "203.0.113.10:443（HTTPS）".into(),
        bytes_up: 126_000,
        bytes_down: 8_000,
        duration_secs: 18 * 60,
        reason: "输入法通常不需要在后台长期联网上传".into(),
        tracing: false,
        evidence_dir: String::new(),
    });

    let privacy_rules = vec![
        PrivacyRule { app: "Weixin.exe".into(), allow: true },
        PrivacyRule { app: "某清理工具".into(), allow: false },
        PrivacyRule { app: "某输入法云组件.exe".into(), allow: false },
    ];

    Snapshot {
        ts: 1,
        privileged: true,
        apps,
        error: None,
        blocked_pkts: 0,
        blocked_bytes: 0,
        security_level: crate::model::SecurityLevel::Medium,
        high_risk_guard: false,
        rule_count: 1,
        notice: None,
        sensors,
        sensor_devices: vec![],
        sensor_history: vec![],
        consent,
        evidence_active: false,
        evidence_label: String::new(),
        evidence_target: String::new(),
        evidence_session_dir: String::new(),
        privacy_rules,
    }
}
