# 天网哨兵 / Windows 版

- 仓库目录：`skynet-firewall-for-Windows`
- 当前版本：0.6.0
- 起点：从 Linux 版 `skynet-firewall` 1.0.76（Windows M1 演示分支）剥离
- 构建目标：`x86_64-pc-windows-msvc`

## 这是什么

纯 Windows 的联网进程观测与按应用阻断工具。**单一 exe** `Skynet-Firewall.exe`：
默认（无参数）是 GUI（普通用户），带 `run` 是 LocalSystem 服务，带 `install` 等
子命令是安装工具。GUI 与服务通过命名管道走 NDJSON 协议。

## 技术栈

Rust 2021；eframe/egui 0.36（glow）；Win32
（`GetExtendedTcpTable`、`GetPerTcpConnectionEStats`、Toolhelp、token/SID、
`SetTcpEntry`）；Windows Filtering Platform（`FwpmFilterAdd0` + `ALE_APP_ID`）；tray-icon。

## 代码入口

- `src/bin/fwmon.rs`: 统一入口，二进制名 `Skynet-Firewall`（GUI 与服务/安装共用，按子命令分发）
- `src/service.rs`: SCM、命名管道服务、NDJSON 会话、install/uninstall/start/stop/query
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

## 内存

- 中文字体（`msyh.ttc`，约 18.8MB）用 `MapViewOfFile` 映射，不读进 Rust 堆；
  字体页属于文件页，不计私有提交，整个进程只映射一次。
- 收进托盘时清空波形/连接历史并调用 `EmptyWorkingSet`，私有工作集约 13–15MB；
  快照、规则、选中项保留，恢复窗口不需要重连服务。
- 窗口最小化时直接 `ShowWindow(SW_RESTORE)` 还原，不依赖最小化窗口里的 egui 重绘。

## 当前状态

- 观测：连接、进程路径、用户、会话、TCP 字节速率可用
- 阻断：WFP app-id 过滤器（连入/连出、V4/V6、排除回环）+ IPv4 旧连接清理
- 服务化：LocalSystem 自启动服务 + 命名管道，GUI 不再提权；关闭 GUI 规则仍生效
- 未实现：按用户过滤、域名归因、ETW 短连接、入站端口防护
- 详细限制见 `README.md`
