//! 高危端口：只用于界面预警，不参与阻断。
//!
//! Windows 版的自动入站防护需要 WFP 才能正确排除回环（Windows 防火墙规则
//! 对 loopback 的排除不可控），第一版不做，所以这里只保留「这个端口危险」的提示。

/// 端口 → 中文说明。刻意不含 22(SSH)：这台机器靠它管理。
pub const HIGH_RISK_PORTS: &[(u16, &str)] = &[
    (3389, "RDP 远程桌面"),
    (5900, "VNC 远程桌面"),
    (5901, "VNC 远程桌面"),
    (5938, "TeamViewer"),
    (4899, "Radmin"),
    (23, "Telnet（明文）"),
    (445, "SMB 文件共享"),
    (135, "Windows RPC"),
    (139, "NetBIOS"),
    (512, "rexec（明文）"),
    (513, "rlogin（明文）"),
    (3306, "MySQL / MariaDB"),
    (5432, "PostgreSQL"),
    (6379, "Redis"),
    (11211, "Memcached"),
    (27017, "MongoDB"),
    (9200, "Elasticsearch"),
    (2375, "Docker API（未加密）"),
    (5985, "WinRM（HTTP）"),
    (5986, "WinRM（HTTPS）"),
    (10000, "Webmin"),
];

/// 这个端口是不是高危，命中返回中文说明。
pub fn high_risk_label(port: u16) -> Option<&'static str> {
    HIGH_RISK_PORTS
        .iter()
        .find(|(p, _)| *p == port)
        .map(|(_, label)| *label)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ssh_is_not_in_the_list() {
        assert!(high_risk_label(22).is_none());
    }

    #[test]
    fn known_remote_control_ports_are_labelled() {
        assert!(high_risk_label(3389).is_some());
        assert!(high_risk_label(6379).is_some());
        assert!(high_risk_label(443).is_none());
    }
}
