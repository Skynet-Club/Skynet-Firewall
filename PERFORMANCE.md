# 性能与验收

## 如何测

`scripts/bench.ps1` 只观察已运行的进程：由 SCM 识别服务 PID，不会启动第二个 `console`、连接管道、重启服务或更改防火墙规则。用原始 Windows PerfProc 计数器的 CPU 时间差除以各进程实际观测时长；100% 指占满**一个逻辑核心**。工作集和私有字节是结束时的值，不是峰值，单位为 MiB。

```powershell
.\scripts\bench.ps1 -Scenario no-client -Seconds 30 -AsJson
.\scripts\bench.ps1 -Scenario window-idle -GuiPid 1234 -Seconds 30 -AsJson
```

将 `1234` 换成实际 GUI PID。可选场景：`no-client`（仅服务）、`window-idle`（窗口不交互）、`tray`、`mini`、`active`、`demo`。后五种需要显式指定 PID，并由操作者先摆好场景；脚本不会猜测窗口形态，也不把 Demo 当作服务的真实负载。比较前后版本时使用相同 DPI、窗口大小、机器及负载；记录 GUI 和服务各自的版本。启动并预热后再开始采样，至少重复三次。`active` 要额外记录负载来源和持续时间。短样本的 0 ms 只表示未观察到 CPU 时间增加。

## 已观测的参考点

本机 Windows 11、release 构建、已部署服务（PID 428）：

| 场景 | 服务 CPU（单核%） | GUI CPU（单核%） | 服务 WS / 私有 (MiB) | GUI WS / 私有 (MiB) |
|---|---|---|---|---|
| no-client（无 GUI，20 s） | 0.00 | — | 13.93 / 3.43 | — |
| window-idle，选中应用无流量（20 s） | 2.24 | 1.62 | 13.93 / 3.57 | 127.03 / 61.46 |
| window-idle，选中应用有流量（25 s） | 2.10 | 7.97 | 13.64 / 3.45 | 127.23 / 60.95 |

- 有 GUI 连接时服务按 2 Hz 采样：CPU 从优化前的 **6.25%** 单核降到 **~2.1–2.5%**（见下）。
- 选中应用有流量时 GUI 的网卡灯 50 ms 衰减动画（380 ms 衰减、每 500 ms 新快照重新点亮）约占 **8%** 单核；这是设计内的流量灯绘制成本，不是后台心跳。选中无流量应用时只有快照驱动的 ~2 fps，GUI 约 **1.6%**。
- GUI 内存主要来自 CJK 字体（文件映射 + 字形缓存）与 OpenGL 资源。

## 服务单帧成本拆解（QA）

`cargo test --release --lib bench_snapshot_breakdown -- --ignored --nocapture`（只读观察，不开 WFP）：

| 阶段 | 优化前 | 优化后 |
|---|---|---|
| `WindowsBackend::snapshot`（观测后端） | 17.4 ms | 1.5 ms |
| 其中：Toolhelp `process_table`（283 进程） | ~9.0 ms | 2 s TTL 缓存 |
| 其中：每 pid 的 exe/用户/会话查询 | ~6–10 ms | 2 s TTL 缓存 |
| 其中：TCP/UDP 表 + ESTATS 读取 | ~1.1 ms | 不变 |
| `sensors::collect`（注册表 ConsentStore 全量枚举） | 19.6 ms | 2 s TTL 缓存（服务侧） |
| `serde_json` 序列化（~70 KB） | 0.08 ms | 不变 |

- 进程元数据（`MetaCache`，`src/platform.rs`，`META_TTL = 2s`）：Toolhelp 表 + 每 pid 的 exe/用户/会话/会话 id 一起 2 秒一刷；新 pid 首次出现时立即补齐；PID 复用由「关闭进程」前的 exe 复核兜底。
- 传感器（`src/service.rs`，`SENSOR_TTL = 2s`）：`sensors::collect` 2 秒一刷，其余帧复用；连接/速率仍 500 ms 实时。
- 两者都只改采集频率，不改变 500 ms 快照、同秒帧逐条处理、命令即时回推。

## 实现约束和优化门槛

- 快照为 500 ms 一帧；同秒帧不是重复数据。不要为了减少解析只取最后一帧，更不要增加固定 GUI 心跳。
- 火柴盒的方向灯由采样流量触发，低于 1 B/s 不亮；无新数据脉冲到期即停，不用动画伪装流量。
- 状态延迟不等于 CPU：命令回推的耗时要从请求到对应确认单独测。不要在装着用户规则的服务上为凑 P50/P95 循环开关；用隔离实例或测试后端，并标明测的是哪一段。
- 主列表使用固定行高的可视区绘制，只为进入视口的应用加载图标。release、1180×720 逻辑视口、合成数据、8 帧预热后 64 帧，本机单次前后对比（P50 / P95，微秒）：32 行 529 / 1019 → 355 / 505；256 行 2738 / 3506 → 459 / 587；1024 行 9500 / 15636 → 1123 / 1431。只测 egui CPU 侧逻辑与布局，不含管道、GPU 和系统合成；复测：`cargo test --release --lib bench_visible_process_rows -- --ignored --nocapture`。
- CJK 字体采用文件映射。旧版整份读入与不加载字体的差值不能直接折算成字体子集可节省的私有内存。
- 进程元数据与传感器采集已做 2 秒 TTL 缓存（见上）。暂不推进 `ConnKey` 重写、压缩字段名、自适应采样；需要针对当前构建的剖析证据，且不得牺牲 PID 复用正确性、快照兼容性和实时性。
