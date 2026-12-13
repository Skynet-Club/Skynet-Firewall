//! 天网哨兵 · Windows 版。
//!
//! 从 Linux 版剥离出来的纯 Windows 实现：只保留 Windows 观测后端、
//! Windows 防火墙阻断、egui 界面与托盘。Linux 的 /proc、eBPF、cgroup、
//! nftables 代码不在这个仓库里。
//!
//! 两个二进制：
//! - `Skynet-Firewall`：界面，普通用户身份启动，需要管理员时自己提权；
//! - `fwhelper`：采集 + 拦截，随界面以管理员身份启动，走 NDJSON 协议。

#[cfg(not(target_os = "windows"))]
compile_error!("skynet-firewall-for-Windows 只支持 Windows；Linux 版请用 skynet-firewall。");

pub mod app;
pub mod firewall;
pub mod ledger;
pub mod mini;
pub mod model;
pub mod platform;
pub mod risk;
pub mod theme;
pub mod tray;
