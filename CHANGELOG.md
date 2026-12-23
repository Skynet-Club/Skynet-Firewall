# 更新日志

## 0.6.1

- 详情卡连接终端：每行按方向着色（上行红 / 下行绿），对端右侧新增两格方向速率
  `↑上行`（红）与 `↓下行`（绿）；对端与远端端口合并为一列（`host:port`），
  悬停显示完整对端与速率；无数据或方向灯关闭的一侧压成暗绿。

## 0.6.0

- **绿色单文件模式**：没有已安装服务时，界面经 UAC 拉起一次性后端（`portable <界面pid>`），
  只服务当前界面；界面关闭后端自动退出，不注册服务、不留后台进程。
- **全量双语化**：中英界面 + 服务/CLI/规则描述全部接入 `i18n`；语言跟随系统，`FWMON_LANG` 可覆盖。
- **按任务管理器对齐进程图标**：16×16 逻辑像素系统小图标、真实 alpha 通道、像素对齐，深色图标不再被抠空。
- **修 WFP 真拦截**：app-id 生成前展开 8.3 短名路径（此前这类路径的规则显示已生效却拦不住）；
  新增 `scripts/wfp-e2e.py` 端到端验收（阻断生效 → 连不通 → 解除 → 恢复 → rules.json 不变）。
- **性能**：进程元数据与传感器采集 2 秒 TTL 缓存（服务有界面连接时 ~6.3% → ~2.2% 单核）。
- **主题 token 化**：颜色与字号集中到 `theme.rs`（`theme::font::*`、`theme::term`）。
- **拆分**：`app/mod.rs` 拆出 `table/detail/titlebar/views/actions/mini_view`。
- 单 exe 封装：GUI 与 LocalSystem 服务合并为一个 `Skynet-Firewall.exe`，
  无参数是界面、`run` 是服务、`install/upgrade/uninstall/start/stop/query`
  是运维子命令（对齐 Skynet Files 的单文件模式）。
- 响应提速：
  - 拦截开关乐观更新——点击立刻翻转，服务端下一条快照带回确认，失败自动翻回；
  - 服务端处理完命令立刻回推一帧快照，不再等下一个 500ms tick；
  - 修复 `snap.ts` 秒级分辨率把 2Hz 快照砍成 1Hz 的去重 bug；
  - 去掉无条件 1Hz 心跳线程，真实模式闲时真正休眠（叫醒浮窗改为显式 request_repaint）。
- 清理死代码：删 `blocked_pkts` / `blocked_bytes` / `high_risk_guard` 等恒为 0
  的协议字段，删 GUI 里从不显示的 `conn_rings` 累加。
- terminal 底部边距对齐 Demo（`bottom: 10px`）。
- 文档/脚本：README、PROJECT 与安装脚本改为单 exe 口径，清掉 `fwhelper` 残留引用。

## 0.5.1

- 上传授权弹窗交互优化：
  - “事件追溯”从复选框改为左右拨动开关；开启后显示保存地址设置和文件夹图标按钮；
  - 支持通过原生文件夹选择对话框设置取证保存根目录，并持久化到 `privacy_rules.json`；
  - 取证会话保存到用户选择的目录下的 `incident-<id>` 子目录；不可写时回退默认目录；
  - 正在取证时修改保存地址会停止旧会话并按新地址重新开始当前取证；
- 进程详情卡新增状态：
  - 已拦截徽标和「状态：已拦截（WFP）」；
  - 正在取证徽标和「取证：正在取证」「证据保存：<完整路径>」。

## 0.5.0

- 上传授权基础版（默认保护）：
  - 对本地工具/输入法等类别（初始模板，不写死厂商黑名单）检测后台外部 ESTAB
    长连接，达到阈值后先阻断再弹窗；
  - 弹窗显示所属应用、发布者、exe、PID、用户、远端、上传/下行字节、持续时间、
    判定原因；按钮为「否 / 拦截（默认）」「是 / 允许」；
  - 增加「事件追溯」复选框：默认不勾选，勾选立即启动当前事件的定向取证，
    只记录目标应用组的连接/上传元数据；取消勾选/停止/15 分钟后自动结束；
  - 允许/拦截决定写入 `privacy_rules.json`，拦截复用 WFP 应用级阻断；
  - 取证目录 `%ProgramData%\SkynetFirewall\evidence\incident-<id>\`，含
    `meta.json`、带 SHA-256 链的 `timeline.jsonl`、`manifest.sha256`；
  - 标题栏显示「正在取证」和停止按钮；超时未处理按拦截处理；
  - 新增隐私检测器单测（提示、证据会话、允许/拦截）。

## 0.4.1

- 传感器历史账本：
  - 服务仅在会话开始/结束/状态变化时追加 `ledger\sensor-<day>.jsonl`，不会每秒刷盘；
  - 服务重启后加载最近 14 天历史会话，按开始时间倒序输出到快照；
  - 传感器页新增「历史记录」卡片，显示最近 50 条会话摘要；
  - 单元测试覆盖 start/stop 去重、历史摘要和账本文件格式；
  - `build.rs` 增加版本环境变量监听，版本变化会刷新 exe 版本资源。

## 0.4.0

- 新增传感器观测（第一阶段）：
  - 服务以 LocalSystem 读取所有已登录用户的
    `CapabilityAccessManager\ConsentStore` 中 `webcam`、`microphone`、`location` 记录；
  - 解析 `NonPackaged` 编码路径，结合存活进程判断是否正在使用（处理 `Stop=0` 残留）；
  - `Snapshot` 新增 `sensors` / `sensor_devices` 字段，旧客户端兼容；
  - GUI 标题栏新增“网络 / 传感器”视图切换，传感器页显示摄像头、麦克风、位置服务
    的使用应用、发布者、PID、用户、持续/最近使用时间；
  - 加速度传感器检测设备存在性（用户态不按应用归因）；位置服务明确提示可能是
    Wi-Fi/IP 定位而非 GPS；
  - `fwservice --once` 也会附带传感器快照，便于命令行核对。

## 0.3.27

- 火柴盒模式隐藏任务栏按钮和 Alt-Tab 项（`WS_EX_TOOLWINDOW`，去掉
  `WS_EX_APPWINDOW`）：主窗口视为最小化到托盘，桌面上只保留 208×88 火柴盒。
- 托盘图标保留；弹回大窗时恢复任务栏按钮。

## 0.3.26

- 火柴盒模式去掉 Windows 11 的圆角和灰色 DWM 边框（`DWMWA_BORDER_COLOR = NONE`、
  `DWMWA_WINDOW_CORNER_PREFERENCE = DONOTROUND`），背景改为纯黑。
- 弹回大窗时恢复默认边框和圆角。

## 0.3.25

- 新增 `assets/skynet.ico`（16–256px 多尺寸），通过 `build.rs` 编译进 exe 的
  PE 资源；资源管理器、桌面、开始菜单快捷方式和任务栏固定项都会显示新图标。
- 安装脚本显式设置快捷方式 `IconLocation`，避免旧快捷方式继续用默认图标。
- 运行时窗口/托盘图标不变，仍使用 `assets/icon-256.png` / `icon-64.png`。

## 0.3.24

- GUI 从 console 子系统改为 Windows 子系统：双击启动不再出现黑色终端窗口，
  也不会在 Windows Terminal 里留下一个「天网哨兵」标签页。
- `--ledger-*` 查询仍可用：只有带这类参数时才附着到父进程控制台。
- 测试包改为把 `Skynet-Firewall.exe`、`fwservice.exe` 直接放在压缩包根目录，
  不再藏在 `dist\` 子目录里。
- 稳定性：
  - 服务安装时配置 SCM 失败恢复动作（崩溃后 5s / 10s / 30s 自动重启），
    Windows 11 家庭版同样适用。
  - GUI 未处理异常会写 `%LOCALAPPDATA%\SkynetFirewall\gui-crash.log` 并弹窗提示；
    服务异常写 `%ProgramData%\SkynetFirewall\service-crash.log`。
  - 界面启动失败不再无声退出，会说明显卡/驱动排查方向。
  - 明确支持 Windows 10 / 11 x64（含家庭版）。

## 0.3.23

- 降低后台常驻内存：
  - 中文字体改为映射系统字体文件（`msyh.ttc`），不再把 18.8MB 字体整份读进堆；
    私有提交内存因此减少约 38MB，收进托盘后私有工作集约 13MB。
  - 收进托盘时清空波形/连接历史，再调用 `EmptyWorkingSet` 把工作集还给系统；
    快照、规则和选中项保留，恢复窗口不需要重连服务。
  - 字体文件整个进程只映射一次，收放窗口不会重复占用地址空间。
- 修复收进托盘后窗口叫不回来：第二个实例或托盘「显示窗口」现在直接用
  `ShowWindow(SW_RESTORE)` 还原主窗口，不再只依赖最小化窗口里的 egui 重绘。

## 0.3.22

- 应用图标重新替换为修改后的 `skynet-firewallAsset-1.png`。
- 原图是非正方形透明 PNG（309×327），按比例居中缩放到 64/256 画布，
  不拉伸；标题栏、任务栏和托盘同步更新。

## 0.3.21

- 应用图标换成 `Pictures/1x/skynet-firewallAsset-1.png`。
- 标题栏和任务栏窗口图标使用 256px 版本；托盘使用 64px 版本。
- 新增 `assets/icon-256.png`；`assets/icon-64.png` 由原图重新采样。

## 0.3.20

- 端口预警从一张平铺的“敏感端口”表改成四类：
  `远程管理` / `文件共享` / `数据库/缓存` / `后门默认端口`。
- 补充远程管理（SSH、FTP、VNC Web、SOCKS/HTTP 代理、Docker API 等）、
  文件共享（NFS、SNMP、LDAP 等）、数据库（SQL Server、Oracle、CouchDB 等）
  和历史 RAT/后门默认端口（31337、12345、27374、4444、5555 等）。
- 筛选 chip 从「敏感应用」改为「服务端口」；详情卡按类别分组显示，
  tooltip 也按类别列出。
- 明确标注后门默认端口是历史弱信号，现代恶意软件不一定会使用这些端口。

## 0.3.19

- 账户筛选的「第三方」改为「应用」。
- 口径：`应用` = 所有非系统进程，当前用户和其他用户的应用都算；
  `用户` = 当前登录用户的应用（是「应用」的子集）；
  `系统` = 系统账户/服务。

## 0.3.18

- 详情卡的动作行移到上半区滚动区之外：系统进程的「作用/风险」再长，
  「拦截 / 关闭进程」也固定可见，不会被滚出视野。
- 上半区最大高度调到 340px，并按窗口高度动态收缩，System/svchost
  的作用、风险、敏感端口和累计流量不再被截掉半行。

## 0.3.17

- 修复 `service.pid` 的 PID 复用误判：旧 pid 被无关进程占用时，新服务会误以为
  “已有一个 fwservice 在运行”，从而不接管 WFP。
- 现在只有该 pid 当前确实还是 `fwservice.exe` 才拒绝接管；否则覆盖 pid 文件。
- 顺带消除界面上残留的“本次不接管防火墙”提示。

## 0.3.16

- 列表列名从「应用」改为「进程 / 服务」。
- 每行增加类型徽标：`应用` / `服务` / `系统`。
  - 系统：System、[System Process]、smss、csrss、wininit、services、lsass、winlogon；
  - 服务：其余 Session 0 进程；普通用户读不到 session 时按系统账户兜底；
  - 应用：交互式用户会话。
- 详情卡增加「作用」与风险提示，覆盖 svchost、services、lsass、csrss、spoolsv、
  explorer、MsMpEng 等常见进程/服务；svchost 明确说明它会同时承载多个服务。
- 同一 exe 同时有服务和用户实例时，类型取更强的那个（系统 > 服务 > 应用）。

## 0.3.15

- 账户筛选改为单选：`全部 / 系统 / 用户 / 第三方`。
  - 系统：SYSTEM、LOCAL SERVICE、NETWORK SERVICE、NT SERVICE\*、NT AUTHORITY\*，
    以及读不到 token 的受保护进程。
  - 用户：当前登录用户启动的进程。
  - 第三方：其余非系统、非当前用户的账户。
- `有流量` 和 `敏感应用` 保留为独立开关。
- 账户口径写进代码注释和测试，避免以后把「第三方」误解成厂商。

## 0.3.14

- 敏感端口筛选的计数从「端口数」改为「应用行数」：System 同时监听 139 + 445
  只算一行，不再出现 chip 显示 3、列表只有 2 条的情况。
- 计数跟随当前搜索 /「有流量」/「他人」过滤；tooltip 里仍然列出具体端口。

## 0.3.13

- 图表/快照刷新从 1Hz 提到 2Hz；波形窗口同步改为 120 点，仍然覆盖一分钟。
- 详情卡上半区固定 280px，分割线成为锚点：切换应用或 tcp/udp 页签时，
  terminal 不再上下窜动；内容超出时只在上半区内部滚动。
- terminal 强制占满内容宽度，UDP 没有数据时也保持和 TCP 同宽。
- 「另有 N 条」的动态提示合并进「连接 N 条 · 显示 M」，不再额外占据
  分割线到 terminal 之间的高度。
- 连接环形窗口改为 120 个采样点，仍覆盖一分钟。

## 0.3.12

- 「敏感端口 N」从右侧孤立提示改成左侧筛选 chip，与「有流量 / 他人」并列。
- 点击只显示正在监听敏感端口的应用；重复端口按端口去重。
- 没有敏感端口时筛选自动失效，避免列表被看不见的开关清空。
- chip 带 tooltip：列出具体端口，并说明不代表外网可达。

## 0.3.11

- 右键菜单在「拦截」和「关闭进程」之间加一条横向分割线。

## 0.3.10

- 列表右键菜单改为上下排列：`拦截` / `解除拦截` 在上，`关闭进程` 在下。
- 仍然复用详情卡的图标 + 中文幽灵动作和两步关闭确认。

## 0.3.9

- 应用列表支持右键菜单：`拦截 / 解除拦截 | 关闭进程`。
- 菜单复用详情卡的幽灵动作和竖线分组，图标、间距、两步关闭确认完全一致。
- 右键执行动作时自动选中该行并打开详情卡。

## 0.3.8

- 去掉底栏右侧的「Windows · 按应用阻断」静态文案。
- 列表行不再弹悬停 tooltip：右侧详情卡已经给出完整信息，
  悬停弹窗会挡住相邻行。

## 0.3.7

- 火柴盒不再跟随原大窗的位置，进入时自动贴到系统工作区右下角。
- 使用 Windows 工作区（已排除任务栏），按系统 DPI 换算，留 12px 边距。
- 多显示器时定位到主显示器右下角；API 失败才退回 egui 的显示器尺寸。

## 0.3.6

- 火柴盒模式去掉整窗的灰色/深绿外框，深色底直接贴到窗口边。
- 雷达盘内部的那圈描边保留，它是仪表面板的层级，不是窗口边框。

## 0.3.5

- 详情卡两个幽灵动作之间拉开间距，并用一条低对比度竖线 `|` 分组。

## 0.3.4

- 详情卡的「拦截 / 解除拦截」和「关闭进程」改为幽灵动作：
  只保留图标 + 中文，不再有按钮底板和边框。
- 悬停只提亮图标和文字；确认关闭时文字转红，仍然保留两步确认。
- 动作行高度从 30px 收到 22px，terminal 因此多出一行空间。

## 0.3.3

- 顶部「高危端口」改为「敏感端口」，并明确 tooltip：只表示本机在监听，
  不代表外网可达；重复端口按端口去重。
- 详情卡的长可执行文件路径改为截断 + 悬停显示全路径，不再与左侧标签重叠。
- 详情卡副标题（厂商 · 用户）同样截断，避免撑破 300px 面板。
- 实测 LocalSystem 服务下速率、连接、累计流量正常。

## 0.3.2

详情卡的连接区不再悬浮在上半截。

- 去掉 terminal 固定 12 行高度；改为填满分割线以下的剩余空间。
- terminal 底边严格落在卡片 12px 内边距上，与左右边距一致。
- 「另有 N 条」提示移到 terminal 上方，不再占用底部空间。
- 窗口很矮时终端至少保留 4 行，避免塌没。

## 0.3.1

性能：降低 CPU 与内存，尤其是 GUI 的重绘和快照体积。

- GUI 重绘：闪烁 60fps → 20fps，空闲 4fps → 1fps；CPU 降一个数量级。
- ESTATS：`SetPerTcpConnectionEStats` 每条连接只调用一次；只对 `ESTAB` 取字节，
  LISTEN/TIME_WAIT 不再产生 syscall。
- 快照每个应用最多 40 条连接（原来 500）；点阻断时按 pid 重扫，仍能断干净。
- 服务端去掉每帧 `Snapshot` 深拷贝；JSON 序列化缓冲复用。
- GUI 清理已退出应用的波形/排序冻结值；服务端清理超量的 totals/vendor 缓存。
- release：fat LTO、codegen-units=1、panic=abort。
- 新增 `PERFORMANCE.md` 与 `scripts/bench.ps1`。
- 实测：服务空转 0 CPU / 8 MB；GUI 私有内存 91 MB（加载系统 CJK 字体），
  不加载时 53 MB。字体子集化是下一步最大收益。

## 0.3.0

服务化：GUI 不再提权，采集与拦截搬进 LocalSystem 服务。

- 新增 `fwservice.exe`：SCM 服务宿主 + install / upgrade / uninstall / start / stop / query。
- 服务注册为自启动，开机后按 `rules.json` 恢复 WFP 过滤器。
- GUI 通过命名管道 `\\.\pipe\skynet-firewall` 连接服务，协议仍是 NDJSON。
- GUI 启动不再弹 UAC；关掉 GUI 后服务继续跑，拦截规则保持生效。
- 管道 ACL：SYSTEM / Administrators 全权，Authenticated Users 读写。
- `fwhelper` 合并进 `fwservice`（`--once` / `--release` / `--wfp-selftest`）。
- 修复单实例唤醒事件不复位导致每帧抢焦点的问题。
- 版本 0.3.0；58 项测试通过，clippy 干净。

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
