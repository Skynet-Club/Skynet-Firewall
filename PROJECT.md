# 天网哨兵 / Windows 版

- 仓库目录：`skynet-firewall-for-Windows`
- 当前版本：0.3.20
- 起点：从 `D:\skynet\skynet-firewall`（Linux 版 1.0.76 / Windows M1 演示分支）剥离
- 构建目标：`x86_64-pc-windows-msvc`

## 这是什么

纯 Windows 的联网进程观测与按应用阻断工具。GUI `Skynet-Firewall.exe`（普通用户）+
`fwservice.exe`（LocalSystem 服务），两者通过命名管道走 NDJSON 协议。

## 技术栈

Rust 2021；eframe/egui 0.36（glow）；Win32
（`GetExtendedTcpTable`、`GetPerTcpConnectionEStats`、Toolhelp、token/SID、
`SetTcpEntry`）；Windows Filtering Platform（`FwpmFilterAdd0` + `ALE_APP_ID`）；tray-icon。

## 代码入口

- `src/bin/fwmon.rs`: GUI，二进制名 `Skynet-Firewall`
- `src/bin/fwservice.rs`: 服务宿主 + install/uninstall/start/stop/query
- `src/service.rs`: SCM、命名管道服务、NDJSON 会话
- `src/client.rs`: GUI 侧管道客户端
- `src/platform.rs`: Win32 观测后端
- `src/firewall.rs`: WFP 过滤器、持久化、断旧连接
- `src/app.rs`: 界面
- `src/model.rs` / `src/ledger.rs`: 协议与账本

## 构建与测试

```powershell
cargo test
cargo build --release
cargo clippy --all-targets -- -D warnings
```

## 与 Linux 版的关系

Linux 版保留在原仓库；这里不包含 `/proc`、eBPF、cgroup、nftables、ksni、
polkit 相关代码。两边的数据协议（`Snapshot` / `Cmd`）保持一致，方便以后抽成
共享 crate。

## 当前状态

- 观测：连接、进程路径、用户、会话、TCP 字节速率可用
- 阻断：WFP app-id 过滤器（连入/连出、V4/V6、排除回环）+ IPv4 旧连接清理
- 服务化：LocalSystem 自启动服务 + 命名管道，GUI 不再提权；关闭 GUI 规则仍生效
- 未实现：按用户过滤、域名归因、ETW 短连接、入站端口防护
- 详细限制见 `README.md`
