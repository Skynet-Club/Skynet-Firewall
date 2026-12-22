//! 天网哨兵 · Windows 版。
//!
//! 从 Linux 版剥离出来的纯 Windows 实现：只保留 Win32 观测后端、
//! WFP 按应用阻断、egui 界面与托盘。Linux 的 /proc、eBPF、cgroup、
//! nftables 代码不在这个仓库里。
//!
//! 两个二进制：
//! - `Skynet-Firewall`：单一 exe。默认（无参数）是界面，普通用户身份通过命名管道连接服务；
//! - 同一 exe 带 `run` 参数是 LocalSystem 服务（采集 + WFP 拦截），带 `install` 等子命令是安装工具。

#[cfg(not(target_os = "windows"))]
compile_error!("skynet-firewall-for-Windows 只支持 Windows；Linux 版请用 skynet-firewall。");

pub mod app;
pub mod client;
pub mod demo;
pub mod firewall;
pub mod i18n;
pub mod icons;
pub mod ledger;
pub mod mini;
pub mod model;
pub mod platform;
pub mod privacy;
pub mod procdesc;
pub mod risk;
pub mod sensors;
pub mod service;
pub mod theme;
pub mod tray;

/// 窗口标题也用来在托盘唤醒时找回主窗口，别在两个地方各写一份。
pub const APP_TITLE: &str = "天网哨兵 · Skynet.Club";
