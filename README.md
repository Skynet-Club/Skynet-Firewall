# 天网哨兵 · Windows 版（skynet-firewall-for-Windows）

<p align="center"><img src="assets/icon-256.png" width="140" alt="Skynet Firewall"></p>

从 Linux 版 `skynet-firewall` 剥离出来的纯 Windows 实现：看住这台机器上联网的进程，
并按应用一键断网。没有 `/proc`、eBPF、cgroup、nftables 代码，也不依赖 WSL。

![社交预览](assets/social-preview.png)

- 谁在联网：应用名、厂商、**哪个 Windows 账户**、哪个会话拉起的、占哪个端口、上下行速率
- 表头上方全机总览：上下行曲线 + 当前值 + 峰值
- 每个应用一条 60 秒心电波形
- 一键阻断：按 **exe 路径** 断掉这个应用，不影响同终端里的其他程序
- 阻断规则持久化：关掉界面、重启机器后规则还在，应用一出现就自动拦住
- 上传授权（基础版）：本地工具/输入法后台长连接上传时先阻断并询问，允许才放行
- 传感器观测（第一阶段）：摄像头、麦克风、位置服务最近由哪个应用使用；
  加速度传感器显示本机是否存在（不按应用归因）

> 版本：0.6.0。观测与按应用阻断（WFP）可用，GUI 不再提权；
> 自动入站端口防护（Linux 版的三档安全级别）还没做。
>
> 支持 Windows 10 / Windows 11 x64（含家庭版）。GUI 以普通用户运行，
> 只有安装/卸载服务需要一次管理员权限；启动 GUI 不会带控制台窗口。
> 崩溃日志：GUI 在 `%LOCALAPPDATA%\SkynetFirewall\gui-crash.log`，
> 服务在 `%ProgramData%\SkynetFirewall\service-crash.log`。

---

## 下载与绿色单文件使用

[Releases](https://github.com/Skynet-Club/skynet-firewall/releases/latest) 提供单文件绿色版
**`SkynetFirewall.exe`**（约 7 MB，免安装）：

- 双击即用：界面以普通权限启动；本机没有已安装的服务时，会弹**一次** UAC 由它拉起
  一次性的提权后端——只服务当前界面，关闭界面即退出，不注册系统服务、不留后台进程。
- 如果之前 `install` 过常驻服务，界面会直接连服务，不再弹 UAC。
- 规则与账本保存在 `%ProgramData%\SkynetFirewall`，把 exe 放到任何目录都沿用同一份规则。
- 界面语言默认跟随系统（中文 Windows → 中文，其它 → English）；`FWMON_LANG=en|zh` 可强制指定。
- 需要开机自启 / 关闭界面后仍持续拦截时，再装常驻服务：

```powershell
SkynetFirewall.exe install     # 注册 LocalSystem 自启动服务（UAC）
SkynetFirewall.exe uninstall   # 撤销服务（保留规则与账本）
```

---

## 架构

```
Skynet-Firewall.exe        GUI，普通用户身份，不需要 UAC
   │  命名管道 \\.\pipe\skynet-firewall
   │  NDJSON：每秒两帧 Snapshot，命令一行一条
   ▼
Skynet-Firewall.exe run    Windows 服务，LocalSystem（同一个 exe）
                           采集 + WFP 拦截 + 账本
```

服务在安装时注册为自启动，开机即按 `rules.json` 恢复规则。GUI 只是显示和下发命令，
本身没有任何特权；关掉 GUI 服务仍在跑，拦截规则继续生效。服务停止/卸载时
WFP 动态会话关闭，内核自动摘掉过滤器。

> 当前版本没有 GUI 连接时服务不采样、不记账（已挂上的过滤器仍然生效）。
> 独立采样线程在路线图里。

所有平台代码都在 `src/platform.rs` 的 `Backend` trait 后面：

```rust
snapshot / is_privileged / block / unblock / release / ...
```

Windows 实现直接用 Win32：

| 数据 | 来源 |
|---|---|
| TCP/UDP 连接 + 拥有者 pid | `GetExtendedTcpTable` / `GetExtendedUdpTable` |
| 每条 TCP 连接累计字节 | `GetPerTcpConnectionEStats`，两次采样差分 |
| pid → exe 全路径 | `QueryFullProcessImageNameW`（Toolhelp 兜底） |
| 应用名 / 厂商 | exe 文件名 + 版本信息 `CompanyName` + 常见程序表 |
| 用户 | 进程 token → `LookupAccountSidW` |
| 会话 | Toolhelp 父链，跳过 shell 与系统常驻进程 |

## 阻断怎么做的

用 **Windows Filtering Platform（WFP）**：

1. 从应用键 `exe#0` 取出 exe 全路径；
2. `FwpmGetAppIdFromFileName0` 生成 app-id；
3. 在自建 provider / sublayer 下加四条过滤器：
   - `ALE_AUTH_CONNECT_V4` / `V6`：出站连接授权时 block；
   - `ALE_AUTH_RECV_ACCEPT_V4` / `V6`：入站连接授权时 block；
4. 每条过滤器带两个条件：`ALE_APP_ID == <该 exe>`，且 `FLAGS` 不含
   `FWP_CONDITION_FLAG_IS_LOOPBACK`——只挡真实网络，不动本机回环；
5. 再按五元组断掉已建立的 **IPv4** 连接（`SetTcpEntry` + `DELETE_TCB`）。

第 5 步不能省：WFP 只拦新连接，不掐旧的，用户会看到「点了阻断还在传」。

**生命周期**：WFP 会话是 `FWPM_SESSION_FLAG_DYNAMIC`，服务退出（包括被强杀）
时内核自动摘掉本次会话加的所有过滤器，不会留幽灵规则。

**用户意图是持久的**：点一次「拦截」写进
`%ProgramData%\SkynetFirewall\rules.json`，关界面/重启/换用户后仍然生效；
服务启动时按 rules.json 重新挂过滤器。要取消只能在界面上逐个解除。

### 语义边界（必须知道）

- **按 exe 路径匹配**：这个 exe 的所有实例都会被断，不区分用户；
- **不做用户级策略**：没有把 `ALE_USER_ID` 加进条件，两个人跑同一个 exe 会一起断；
- **已建立的 IPv6 连接断不掉**：Win32 没有公开的 `SetTcpEntry` IPv6 等价物；
  规则生效后新连接仍会被挡；
- **WFP 不提供按过滤器的计数器**，界面上的「拦了多少包」不显示；
- **不做入站端口防护**：三档安全级别是策略层的活，这一版没有；
- **不做域名归因**：没有 ETW/DNS 抓包，界面只显示 IP；
- **短连接计数恒为 0**：没有 ETW 事件源，秒级采样看不到的短连接会漏；
- **受保护进程**（如 MsMpEng.exe）拿不到 exe 全路径，无法按程序拦截。

## 和 Linux 版的差异

| 能力 | Linux 版 | Windows 版 |
|---|---|---|
| 观测 | `ss` + `/proc` + eBPF | `GetExtendedTcpTable` + ESTATS |
| 按应用阻断 | cgroup v2 + nftables `socket cgroupv2` | WFP `ALE_APP_ID` 过滤器 |
| 已建立连接 | `ss -K` 按五元组 | `SetTcpEntry`（仅 IPv4） |
| 域名归因 | TLS SNI + DNS 抓包 | 未实现 |
| 短连接事件 | eBPF/bpftrace | 未实现 |
| 入站端口防护 | 三档安全级别 | 未实现 |
| 持久化 | `/var/lib/skynet-firewall` | `%ProgramData%\SkynetFirewall` |
| 账本 | JSONL | JSONL（同格式） |

## 构建

需要 Rust stable 和 MSVC toolchain：

```powershell
cargo test
cargo build --release

# 只观察已运行的服务，不启停服务、不改 WFP 规则
.\scripts\bench.ps1 -Scenario no-client -Seconds 30 -AsJson
```

性能数据与优化建议见 `PERFORMANCE.md`。

产物：

- `target\release\Skynet-Firewall.exe`（GUI + 服务 + 安装工具，单 exe）

## 安装与运行

```powershell
# 1. 安装（需要管理员；会注册 LocalSystem 自启动服务并启动）
.\scripts\install.ps1

# 2. 启动界面（普通用户，不弹 UAC）
& "$env:ProgramFiles\SkynetFirewall\Skynet-Firewall.exe"
```

开发时也可以前台跑服务，方便看日志：

```powershell
# 管理员 PowerShell
.\target\release\Skynet-Firewall.exe console
# 另一个普通 PowerShell
.\target\release\Skynet-Firewall.exe
```

排障 / 运维子命令（同一个 exe，用子命令区分）：

```powershell
.\Skynet-Firewall.exe query      # 服务状态
.\Skynet-Firewall.exe start|stop
.\Skynet-Firewall.exe --once     # 打一份快照就退出，不碰 WFP
.\Skynet-Firewall.exe --release  # 清理 pid 文件（WFP 会话随进程退出自动摘除）

# 管理员自检：给一个真实 exe 挂四条 WFP 过滤器，立刻撤销（不写 rules.json）
.\Skynet-Firewall.exe --wfp-selftest C:\Windows\System32\notepad.exe

.\Skynet-Firewall.exe --ledger-top 24h
.\Skynet-Firewall.exe --ledger-tail 20
```

卸载：

```powershell
.\scripts\uninstall.ps1   # 停服务、摘过滤器、删目录和快捷方式
```

安装包没有做代码签名；从网上下载后 Windows SmartScreen 会拦，这是预期行为，
正式分发前需要 EV 证书。

## 数据

| 路径 | 内容 |
|---|---|
| `%ProgramData%\SkynetFirewall\rules.json` | 用户设置的拦截规则（持久意图） |
| `%ProgramData%\SkynetFirewall\service.pid` | 服务单实例锁 |
| `%ProgramData%\SkynetFirewall\ledger\` | 每应用每分钟流量与每次动作的 JSONL 账本 |

## 代码入口

- `src/bin/fwmon.rs`：统一入口（二进制名 `Skynet-Firewall`）——GUI 与服务/安装共用，按子命令分发
- `src/service.rs`：SCM 分发、命名管道服务、NDJSON 会话、安装/卸载/启停
- `src/client.rs`：GUI 侧的管道客户端
- `src/platform.rs`：Win32 观测后端
- `src/firewall.rs`：WFP 过滤器 + 持久化 + 断旧连接
- `src/app/`：界面（`mod.rs` 状态与事件循环 + `table` / `detail` / `titlebar` / `views` / `actions` / `mini_view` / `widgets` / `term` / `rule_ui` / `sensors_ui` / `placement`）
- `src/model.rs`：NDJSON 协议类型
- `src/ledger.rs`：账本
- `src/risk.rs`：敏感端口提示

## 路线图

1. 按用户过滤：把 `FWPM_CONDITION_ALE_USER_ID` 加进条件；
2. 管道 ACL 收紧到「交互式登录用户」而不是所有 Authenticated Users；
3. 入站端口策略（三档安全级别），同样用 WFP + 回环排除；
4. 无 GUI 时也持续采样/记账（独立采样线程）；
5. ETW 短连接事件；
6. 域名归因（ETW DNS / TLS SNI）；
7. 安装包与代码签名。

## 许可

MIT，见 [`LICENSE`](LICENSE)。
