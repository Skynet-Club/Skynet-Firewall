# Windows GUI 截图验收（演示数据）

在已登录、未锁屏的 Windows 桌面上运行；应用所在显示器先设为 **150%**，工作区能容纳 1920×1290 的主窗。脚本实测窗口 DPI 必须是 144，不改系统设置，也不把 100% 的图放大充数。只选择本项目支持 `FWMON_DEMO=1` 的可信 GUI exe。

需要 Python 3.9+、Pillow 11.2.1+（支持 Windows 窗口句柄截图）和 pywin32。新环境可运行 `python -m pip install "Pillow>=11.2.1" pywin32`。在仓库根目录打开 PowerShell：

```powershell
# 指定一个已存在的 scratch 目录；路径不要指向仓库。默认 exe 是 target/release/Skynet-Firewall.exe。
python scripts/gui-qa.py --out 'D:/Programs/hermes/cache/scratch'
# 或指定刚构建的 exe，只验指定场景：
python scripts/gui-qa.py --exe './target/release/Skynet-Firewall.exe' --out 'D:/Programs/hermes/cache/scratch' --scenes detail sensors
```

每场景单独启动一个演示实例，剔除继承的 `FWMON_*`，固定 `FWMON_DEMO=1`、`FWMON_DEMO_NOMODAL=1`，不传服务命令。每次在输出目录内创建唯一的 `fwmon-gui-*` 子目录，不清空已有目录、不覆盖上次结果。每场景最多等 25 秒，超时或像素断言失败返回非零。只通过本次启动的进程句柄清理，不按名称结束其它 GUI 或服务。

| `--scenes` | 截图方式 | 必须可见的证据 |
|---|---|---|
| `main` | egui 原帧，固定选中 notepad.exe | 网络应用表、红色已拦截行；右下没有绿色连接地址 |
| `detail` | egui 原帧，固定选中 chrome.exe | 同一应用表，但右侧切到 Chrome，右下有多行绿色连接地址 |
| `sensors` | `FWMON_QA_VIEW=sensors` + egui 原帧 | 纵向堆放的跨栏传感器卡片及记录文字，而非网络表 |
| `mini` | `FWMON_QA_MINI=1`、`FWMON_QA_KEEP=1`；等本进程窗口缩小后按 HWND 抓取 | 408×198 小窗，顶部绿色读数和下部绿色波形同时存在 |

前三张必须是 1920×1290。火柴盒除了检查内容，还必须位于进入前大窗所在显示器的可用工作区右下角。脚本读取独立的 Windows 工作区和客户区屏幕坐标；在 144 DPI 下右、下各留 27 个物理像素（18 个逻辑像素），允许 1 像素舍入误差。不能拿一张裁好的小窗截图代替停靠位置检查。主窗内建截图比火柴盒切换更早触发，所以火柴盒不用 `FWMON_QA_SHOT`，也不截取其他桌面窗口。每张图解码并检查对应像素区域后才改成正式文件名并输出 `PASS` 和测量值；失败的 `*.candidate.png` 不是通过结果。界面重排或配色有意改动时先目检候选图，再调整断言。此流程不验证真实流量、服务连通、实机传感器权限或防火墙拦截。
