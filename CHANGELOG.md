# 更新日志

## 0.2.0

把按应用阻断从 Windows 防火墙 `netsh` 规则换成 **WFP**。

- 每个应用挂四条过滤器：`ALE_AUTH_CONNECT_V4/V6`（出站）+
  `ALE_AUTH_RECV_ACCEPT_V4/V6`（入站），条件为 `ALE_APP_ID == exe`。
- 过滤器额外带 `FLAGS` 不含 `FWP_CONDITION_FLAG_IS_LOOPBACK`，本机回环流量不受影响。
- WFP 会话使用 `FWPM_SESSION_FLAG_DYNAMIC`：helper 退出（包括被强杀）时
  内核自动摘掉本次加的过滤器，不再依赖 `applied.json` 清理。
- 用户意图仍持久化在 `%ProgramData%\SkynetFirewall\rules.json`。
- 添加 `fwhelper --wfp-selftest <exe>`：管理员自检，给一个真实 exe 挂过滤器后立刻撤销。
- 界面文案、README、项目说明同步到 WFP；版本 0.2.0。

测试：58 项通过；`cargo clippy -D warnings` 干净。

## 0.1.0

从 Linux 版剥离出的纯 Windows 版本：

- Win32 观测：`GetExtendedTcpTable` / `GetExtendedUdpTable` / ESTATS / Toolhelp / token SID。
- 按应用阻断：Windows 防火墙 `program=` 规则 + `SetTcpEntry` 断旧连接。
- 保留 egui 界面、托盘、迷你窗、NDJSON 协议、JSONL 账本。
- 删除 `/proc`、eBPF、cgroup、nftables、ksni、polkit 代码。
