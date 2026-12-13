# 天网哨兵 · Windows 版（skynet-firewall-for-Windows）

从 Linux 版 `skynet-firewall` 剥离出来的纯 Windows 实现：看住这台机器上联网的进程，
并按应用一键断网。没有 `/proc`、eBPF、cgroup、nftables 代码，也不依赖 WSL。

- 谁在联网：应用名、厂商、**哪个 Windows 账户**、哪个会话拉起的、占哪个端口、上下行速率
- 表头上方全机总览：上下行曲线 + 当前值 + 峰值
- 每个应用一条 60 秒心电波形
- 一键阻断：按 **exe 路径** 断掉这个应用，不影响同终端里的其他程序
- 阻断规则持久化：关掉界面、重启机器后规则还在，应用一出现就自动拦住

> 版本：0.2.0。观测与按应用阻断（WFP）可用；自动入站端口防护
> （Linux 版的三档安全级别）还没做。

---

## 架构

```
Skynet-Firewall.exe   GUI，普通用户启动，需要管理员时自己弹 UAC 重启
   │  stdin/stdout，NDJSON：每秒一帧 Snapshot，命令一行一条
   ▼
fwhelper.exe          采集 + 拦截，随 GUI 以管理员身份运行
```

两个进程的原因和 Linux 版一样：采集别人的进程和改防火墙要管理员，界面不需要；
分开之后 GUI 崩了也不会留下一个提权窗口。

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

**生命周期**：WFP 会话是 `FWPM_SESSION_FLAG_DYNAMIC`，helper 退出（包括被强杀）
时内核自动摘掉本次会话加的所有过滤器，不会留幽灵规则。

**用户意图是持久的**：点一次「拦截」写进
`%ProgramData%\SkynetFirewall\rules.json`，关界面/重启后仍然生效；
下次 helper 启动时按 rules.json 重新挂过滤器。要取消只能在界面上逐个解除。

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
```

产物：

- `target\release\Skynet-Firewall.exe`
- `target\release\fwhelper.exe`（必须和 GUI 放在同一目录）

## 运行

```powershell
.\target\release\Skynet-Firewall.exe
```

首次启动会弹 UAC：同意后 GUI 以管理员身份重启，采集器也会继承管理员权限。
取消 UAC 仍能启动，但**只有连接列表，没有速率，也不能拦截**；右上角可以重试提权。

排障 / 运维子命令：

```powershell
.\fwhelper.exe --once       # 打一份快照就退出，不碰 WFP
.\fwhelper.exe --release    # 清理 pid 文件（WFP 会话随进程退出自动摘除）

# 管理员自检：给一个真实 exe 挂四条 WFP 过滤器，立刻撤销（不写 rules.json）
.\fwhelper.exe --wfp-selftest C:\Windows\System32\notepad.exe

.\Skynet-Firewall.exe --ledger-top 24h
.\Skynet-Firewall.exe --ledger-tail 20
```

## 安装

```powershell
# 需要管理员
.\scripts\install.ps1
```

会复制到 `%ProgramFiles%\SkynetFirewall`，并在开始菜单建快捷方式。
卸载：

```powershell
.\scripts\uninstall.ps1   # 先摘规则，再删目录和快捷方式
```

安装包没有做代码签名；从网上下载后 Windows SmartScreen 会拦，这是预期行为，
正式分发前需要 EV 证书。

## 数据

| 路径 | 内容 |
|---|---|
| `%ProgramData%\SkynetFirewall\rules.json` | 用户设置的拦截规则（持久意图） |
| `%ProgramData%\SkynetFirewall\helper.pid` | 采集器单实例锁 |
| `%ProgramData%\SkynetFirewall\ledger\` | 每应用每分钟流量与每次动作的 JSONL 账本 |

## 代码入口

- `src/bin/fwmon.rs`：GUI（二进制名 `Skynet-Firewall`）
- `src/bin/fwhelper.rs`：管理员采集/拦截进程
- `src/platform.rs`：Win32 观测后端
- `src/firewall.rs`：WFP 过滤器 + 持久化 + 断旧连接
- `src/app.rs`：界面
- `src/model.rs`：NDJSON 协议类型
- `src/ledger.rs`：账本
- `src/risk.rs`：高危端口提示

## 路线图

1. 按用户过滤：把 `FWPM_CONDITION_ALE_USER_ID` 加进条件；
2. 服务化：GUI 低权限 + `fwservice`（LocalSystem）+ 命名管道，而不是让 GUI 整体提权；
3. 入站端口策略（三档安全级别），同样用 WFP + 回环排除；
4. ETW 短连接事件；
5. 域名归因（ETW DNS / TLS SNI）；
6. 安装包与代码签名。
