//! 服务端口分类：只用于界面预警与筛选，不参与自动阻断。
//!
//! 三类来源不同，不能混成一句“高危”：
//! - 远程管理：RDP / VNC / TeamViewer / WinRM 等，合法工具，暴露才危险；
//! - 文件共享 / 局域网：RPC、NetBIOS、SMB、NFS，Windows 正常功能也可能用；
//! - 数据库 / 缓存：MySQL、Redis、MongoDB 等，通常不该对外；
//! - 后门默认端口：老式 RAT/木马的默认 listener，历史信号，现代恶意软件不一定会用。
//!
//! 统一叫“服务端口”是为了避免把“正在监听”说成“已经中招”。

/// 端口类别。顺序就是详情卡里展示的顺序。
use crate::i18n::tr;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RiskCategory {
    Remote,
    FileShare,
    Database,
    Backdoor,
}

impl RiskCategory {
    pub fn label(self) -> &'static str {
        match self {
            RiskCategory::Remote => tr("远程管理", "Remote admin"),
            RiskCategory::FileShare => tr("文件共享", "File sharing"),
            RiskCategory::Database => tr("数据库/缓存", "Database/cache"),
            RiskCategory::Backdoor => tr("后门默认端口", "Backdoor default port"),
        }
    }
}

pub struct RiskPort {
    pub port: u16,
    pub category: RiskCategory,
    pub service: &'static str,
}

const fn p(port: u16, category: RiskCategory, service: &'static str) -> RiskPort {
    RiskPort {
        port,
        category,
        service,
    }
}

/// 只收“监听时要提醒”的端口；不包含 80/443/53/123 这类日常端口。
pub const RISK_PORTS: &[RiskPort] = &[
    // 远程管理 / 远程桌面
    p(21, RiskCategory::Remote, "FTP（明文）"),
    p(22, RiskCategory::Remote, "SSH"),
    p(23, RiskCategory::Remote, "Telnet（明文）"),
    p(69, RiskCategory::Remote, "TFTP"),
    p(873, RiskCategory::Remote, "rsync"),
    p(1080, RiskCategory::Remote, "SOCKS 代理"),
    p(3128, RiskCategory::Remote, "HTTP 代理"),
    p(3389, RiskCategory::Remote, "RDP 远程桌面"),
    p(5800, RiskCategory::Remote, "VNC Web"),
    p(5900, RiskCategory::Remote, "VNC 远程桌面"),
    p(5901, RiskCategory::Remote, "VNC 远程桌面"),
    p(5902, RiskCategory::Remote, "VNC 远程桌面"),
    p(5938, RiskCategory::Remote, "TeamViewer"),
    p(4899, RiskCategory::Remote, "Radmin"),
    p(5985, RiskCategory::Remote, "WinRM（HTTP）"),
    p(5986, RiskCategory::Remote, "WinRM（HTTPS）"),
    p(10000, RiskCategory::Remote, "Webmin"),
    p(2375, RiskCategory::Remote, "Docker API（未加密）"),
    p(2376, RiskCategory::Remote, "Docker API（TLS）"),
    // 文件共享 / 局域网
    p(111, RiskCategory::FileShare, "rpcbind/NFS"),
    p(135, RiskCategory::FileShare, "Windows RPC"),
    p(137, RiskCategory::FileShare, "NetBIOS 名称"),
    p(138, RiskCategory::FileShare, "NetBIOS 数据报"),
    p(139, RiskCategory::FileShare, "NetBIOS 会话"),
    p(161, RiskCategory::FileShare, "SNMP"),
    p(389, RiskCategory::FileShare, "LDAP"),
    p(445, RiskCategory::FileShare, "SMB 文件共享"),
    p(512, RiskCategory::FileShare, "rexec（明文）"),
    p(513, RiskCategory::FileShare, "rlogin（明文）"),
    p(2049, RiskCategory::FileShare, "NFS"),
    // 数据库 / 缓存 / 搜索
    p(1433, RiskCategory::Database, "SQL Server"),
    p(1521, RiskCategory::Database, "Oracle"),
    p(3306, RiskCategory::Database, "MySQL / MariaDB"),
    p(5432, RiskCategory::Database, "PostgreSQL"),
    p(5984, RiskCategory::Database, "CouchDB"),
    p(6379, RiskCategory::Database, "Redis"),
    p(9042, RiskCategory::Database, "Cassandra"),
    p(9200, RiskCategory::Database, "Elasticsearch"),
    p(9300, RiskCategory::Database, "Elasticsearch 集群"),
    p(11211, RiskCategory::Database, "Memcached"),
    p(27017, RiskCategory::Database, "MongoDB"),
    p(27018, RiskCategory::Database, "MongoDB"),
    p(8086, RiskCategory::Database, "InfluxDB"),
    // 历史后门 / RAT 默认端口（弱信号）
    p(666, RiskCategory::Backdoor, "老式后门"),
    p(1001, RiskCategory::Backdoor, "Silencer"),
    p(1026, RiskCategory::Backdoor, "RSM"),
    p(1120, RiskCategory::Backdoor, "NetBus"),
    p(113, RiskCategory::Backdoor, "Shiver"),
    p(1234, RiskCategory::Backdoor, "Valvo line / 老式后门"),
    p(1243, RiskCategory::Backdoor, "SubSeven"),
    p(1337, RiskCategory::Backdoor, "多种 C2/工具默认"),
    p(3127, RiskCategory::Backdoor, "MyDoom 相关后门"),
    p(4000, RiskCategory::Backdoor, "RA"),
    p(4444, RiskCategory::Backdoor, "Metasploit 默认 listener"),
    p(5555, RiskCategory::Backdoor, "ADB / 部分 Android RAT"),
    p(6400, RiskCategory::Backdoor, "Thing"),
    p(6667, RiskCategory::Backdoor, "IRC botnet / Bionet"),
    p(6711, RiskCategory::Backdoor, "SubSeven"),
    p(6776, RiskCategory::Backdoor, "SubSeven"),
    p(6969, RiskCategory::Backdoor, "GateCrash"),
    p(7597, RiskCategory::Backdoor, "Qaz"),
    p(7777, RiskCategory::Backdoor, "GodMsg / 老式后门"),
    p(7626, RiskCategory::Backdoor, "Gdoor"),
    p(10100, RiskCategory::Backdoor, "Gift"),
    p(10048, RiskCategory::Backdoor, "Delf"),
    p(11000, RiskCategory::Backdoor, "Senna Spy"),
    p(12345, RiskCategory::Backdoor, "NetBus"),
    p(12346, RiskCategory::Backdoor, "NetBus"),
    p(12349, RiskCategory::Backdoor, "Bionet"),
    p(20034, RiskCategory::Backdoor, "NetBus 2"),
    p(21544, RiskCategory::Backdoor, "GirlFriend"),
    p(22222, RiskCategory::Backdoor, "Rux"),
    p(23432, RiskCategory::Backdoor, "Asylum"),
    p(25685, RiskCategory::Backdoor, "Moon Pie"),
    p(27374, RiskCategory::Backdoor, "SubSeven"),
    p(
        31337,
        RiskCategory::Backdoor,
        "Back Orifice / Meterpreter / Ncat",
    ),
    p(31338, RiskCategory::Backdoor, "Net Spy"),
    p(54320, RiskCategory::Backdoor, "Back Orifice 2000"),
    p(54321, RiskCategory::Backdoor, "Back Orifice 2000"),
    p(64666, RiskCategory::Backdoor, "RSM"),
];

/// 这个端口属于哪一类。端口号相同只保留第一条。
pub fn risk(port: u16) -> Option<&'static RiskPort> {
    RISK_PORTS.iter().find(|r| r.port == port)
}

/// 兼容旧调用：只要中文服务名。
pub fn high_risk_label(port: u16) -> Option<&'static str> {
    risk(port).map(|r| tr(r.service, service_en(r.service)))
}

/// RISK_PORTS 是 const 表，里面只能写中文原文；显示时再按语言映射成英文。
fn service_en(zh: &'static str) -> &'static str {
    match zh {
        "FTP（明文）" => "FTP (plaintext)",
        "Telnet（明文）" => "Telnet (plaintext)",
        "SOCKS 代理" => "SOCKS proxy",
        "HTTP 代理" => "HTTP proxy",
        "RDP 远程桌面" => "RDP remote desktop",
        "VNC 远程桌面" => "VNC remote desktop",
        "Docker API（未加密）" => "Docker API (unencrypted)",
        "Docker API（TLS）" => "Docker API (TLS)",
        "WinRM（HTTP）" => "WinRM (HTTP)",
        "WinRM（HTTPS）" => "WinRM (HTTPS)",
        "NetBIOS 名称" => "NetBIOS name",
        "NetBIOS 数据报" => "NetBIOS datagram",
        "NetBIOS 会话" => "NetBIOS session",
        "SMB 文件共享" => "SMB file sharing",
        "rexec（明文）" => "rexec (plaintext)",
        "rlogin（明文）" => "rlogin (plaintext)",
        "Elasticsearch 集群" => "Elasticsearch cluster",
        "老式后门" => "Legacy backdoor",
        "Valvo line / 老式后门" => "Valvo line / legacy backdoor",
        "多种 C2/工具默认" => "Used by many C2/tools",
        "MyDoom 相关后门" => "MyDoom-related backdoor",
        "Metasploit 默认 listener" => "Metasploit default listener",
        "ADB / 部分 Android RAT" => "ADB / some Android RATs",
        "GodMsg / 老式后门" => "GodMsg / legacy backdoor",
        other => other,
    }
}

/// 把一组端口按类别整理成可读文本：`远程管理：3389·RDP、5900·VNC`
pub fn describe_grouped(ports: &[u16]) -> String {
    let mut rows: Vec<(RiskCategory, Vec<String>)> = Vec::new();
    for port in ports {
        let Some(r) = risk(*port) else { continue };
        let line = format!("{} {}", r.port, r.service);
        match rows.iter_mut().find(|(c, _)| *c == r.category) {
            Some((_, v)) => {
                if !v.contains(&line) {
                    v.push(line);
                }
            }
            None => rows.push((r.category, vec![line])),
        }
    }
    rows.into_iter()
        .map(|(c, v)| format!("{}：{}", c.label(), v.join("、")))
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ssh_is_a_remote_port() {
        assert_eq!(risk(22).map(|r| r.category), Some(RiskCategory::Remote));
    }

    #[test]
    fn backdoor_defaults_are_labelled_as_such() {
        assert_eq!(
            risk(31337).map(|r| r.category),
            Some(RiskCategory::Backdoor)
        );
        assert_eq!(
            risk(27374).map(|r| r.category),
            Some(RiskCategory::Backdoor)
        );
    }

    #[test]
    fn everyday_web_ports_are_not_flagged() {
        assert!(risk(80).is_none());
        assert!(risk(443).is_none());
        assert!(risk(53).is_none());
    }

    #[test]
    fn grouped_output_mentions_categories() {
        let s = describe_grouped(&[3389, 445, 3306, 31337]);
        assert!(s.contains("远程管理"));
        assert!(s.contains("文件共享"));
        assert!(s.contains("数据库/缓存"));
        assert!(s.contains("后门默认端口"));
    }
}
