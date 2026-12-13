# 性能笔记

目标：服务常驻不占 CPU、不动内存；GUI 打开时一眼看不出它在跑。

以下数字是这台机器（Windows 11，x86_64）上的实测，release 构建。
不是基准测试，只是用来判断「优化有没有效果」。

## 本轮已做

| 改动 | 效果 |
|---|---|
| 灯闪烁重绘 60fps → 20fps，空闲 4fps → 1fps | GUI CPU 从 **266 ms/10s** 降到 **16–80 ms/8s**（约 0.2–1% 单核） |
| ESTATS 启用只做一次（`SetPerTcpConnectionEStats`），之后每秒只 `Get` | 每条 TCP 连接每秒少一次写调用；连接多时是数量级的差别 |
| 只对 `ESTAB` 连接取字节；LISTEN/TIME-WAIT 直接跳过 | 服务器上大量 TIME_WAIT 不再产生 syscall |
| 快照每个应用最多 40 条连接（原来 500），阻断时按 pid 重扫 | 每秒序列化的字符串/JSON 大幅减少；点阻断仍能断干净 |
| 服务端不再 `snap.clone()`，序列化缓冲复用 | 每秒少一次整份 Snapshot 深拷贝；JSON 不再每秒新分配 |
| GUI 清掉已退出应用的波形/排序冻结值 | 长跑不再累积死 key |
| `totals` / `vendor_cache` 超过阈值清理 | 长期运行内存不随历史应用无限增长 |
| 服务空闲轮询 50ms → 100ms | 每秒唤醒次数减半，命令延迟仍 <100ms |
| release：fat LTO、codegen-units=1、panic=abort | 运行时更快、体积更小；代价是构建慢 |

## 实测

| 场景 | CPU | 工作集 | 私有内存 |
|---|---|---|---|
| 服务空转（无 GUI） | **0 ms / 10s** | 7.8 MB | — |
| 服务 + GUI，未加载 CJK 字体 | 16–80 ms / 8s | 109 MB | 53 MB |
| 服务 + GUI，加载系统 msyh.ttc | 16–80 ms / 8s | 147 MB | 91 MB |
| `fwservice --once`（预热后） | 45 ms | — | — |

结论：

1. **CPU 的大头是重绘频率，不是 JSON。** 把 4fps/60fps 改成 1fps/20fps 后，
   同样的数据量 CPU 降了一个数量级。
2. **GUI 内存的大头是系统 CJK 字体。** 加载 `msyh.ttc`（18.8 MB）后，
   egui 解析 + 字形缓存让私有内存多了约 **37 MB**。
3. 服务本身很轻：空转 0 CPU、8 MB 工作集。

## 还能继续压的（按收益排序）

### 1. 内嵌 CJK 子集字体（最大收益，约 -35 MB）

现在从 `C:\Windows\Fonts\msyh.ttc` 读整个 18.8 MB 文件。egui 不支持系统字体句柄，
只能把字节读进内存。

做法：把界面实际用到的汉字（几百个）用 `pyftsubset` 从 Noto Sans SC 切一个
TTF 子集（通常 200–500 KB），作为 `assets/font-subset.ttf` 内嵌：

```bash
pyftsubset NotoSansSC-Regular.otf \
  --text-file=ui-chars.txt \
  --output-file=assets/font-subset.ttf \
  --flavor=  --no-hinting
```

预期：GUI 私有内存从 ~91 MB 降到 ~55 MB，工作集从 ~147 MB 降到 ~110 MB，
并且不再依赖机器装没装中文字体。

### 2. 进程元数据缓存（CPU）

现在每秒都做一次 Toolhelp 全量快照，并对每个 pid 调一次
`QueryFullProcessImageNameW` + token/SID + 父链。

可以缓存 2–3 秒：

- `process_table`：2 秒；
- exe 全路径、用户、会话：2 秒；
- 用 `(pid, 创建时间)` 做 key，彻底避免 PID 复用导致的错配。

预期：每秒系统调用少一半以上；桌面场景 CPU 再降 1–2 ms/s。

### 3. ConnectionKey 去字符串（CPU / 内存）

`ConnKey` 现在每个连接存两份 `String`（本地/对端 IP），每秒重建一次
`HashMap`。可以改成：

```rust
enum Addr { V4([u8;4]), V6([u8;16]) }
struct ConnKey { pid: u32, local: Addr, lport: u16, remote: Addr, rport: u16 }
```

只有序列化给界面时才格式化 IP。连接数上百时，这能省掉每秒上千次小分配。

### 4. 快照字段缩短 / 按需拉连接

- `serde` 字段名改短（`conns`、`up`、`down`…），38 KB 的快照能再小 20–30%。
- 详情卡只在选中应用时拉完整连接；平时快照里每个应用只带 3–5 条。
  现在 40 条已经是折中，进一步可以做到「列表不带连接，点开再要」。

### 5. 采样自适应

- 没有任何流量时，快照 1 秒一帧没问题；有客户端但窗口最小化时，
  可以降到 2 秒一帧，波形仍然够看。
- 服务没有 GUI 连接时目前不采样（CPU 0），如果以后要持续记账，
  建议独立采样线程 + 1 秒固定周期，避免和管道客户端耦合。

### 6. 少量分配优化

- `tcp_table_v4/v6` 的 `Vec<u8>` 缓冲区可以跨帧复用，避免每秒 4 次扩容。
- GUI 解析快照时只保留最后一帧（如果积压多帧），少解析几次。
- `vendors` 的版本信息读取已经按 exe 缓存，不用再动。

## 不建议做的

- 不要为了省内存把 `Snapshot` 改成增量协议。现在 1 Hz、几十 KB，
  复杂度换不来多少收益。
- 不要用 `--release` 的 `opt-level="s"` 换体积：GUI 的瓶颈在重绘和字体，
  不在指令数；`s` 只会让 1 Hz 的采样/解析更慢。
- 不要去掉 WFP 的 dynamic 会话。它是「崩溃不留规则」的根基，
  省下来的清理逻辑不值得。
