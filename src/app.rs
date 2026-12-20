//! 界面：联网进程的实时表 + 每个应用的心电波形 + 拦截开关。
//!
//! 排版纪律（跟机库一致）：所有列定宽、数字右对齐、等宽字体。数值从 9 B/s 涨到
//! 900 MB/s 时列不能动——否则整张表每秒都在抖，看着累还容易点错。

use crate::model::{human_bytes, human_rate, AppKind, AppNet, Cmd, Conn, Snapshot};
use crate::theme;
use egui::{
    pos2, vec2, Align, Align2, Button, Color32, CornerRadius, FontId, Frame, Layout, Margin, Pos2,
    Rect, RichText, Sense, Stroke, StrokeKind, Ui,
};
use std::collections::HashMap;
use std::fs::File;
use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::Duration;

/// 波形点数 = 120。服务每秒发两帧，所以仍然是一分钟满格。
const WAVE_LEN: usize = 120;

/// 表格行高。
const ROW_H: f32 = 38.0;
/// 详情卡上半区最大高度：分割线锚在这里，切换应用/页签时下面的 terminal 不上下窜。
/// 上半区下面必须留给动作行、分割线、页签和 terminal 的高度（动作 ~42 + 分隔 ~19 + 终端 ~198）。
/// 滚动区吃掉除这块外的全部高度，terminal 才贴底、不悬浮。
const DETAIL_BOTTOM_RESERVED: f32 = 265.0;

// 总览右端的读数块：竖排三行，宽高都写死。
// 宽度固定 = 图标那一列和数值右端都不会随数字位数移动；高度固定 = 三行永远在同一处。
/// 92 = 图标列 21（「峰值」两字）+ 最长数值 38 + 单位区 30，再留 3px 缝。
/// 宽一多，图标和数字之间就空出一大截——这才是「icon 太靠左」的根源。
const RATE_BLOCK_W: f32 = 92.0;
/// 行距。13 时三行挤成一块，26 让每行都有呼吸。
const RATE_LINE_H: f32 = 26.0;
/// 单位区固定宽度：B/s 与 MB/s 都占这么宽，换单位时数字不会被推走。
const SLOT_UNIT: f32 = 30.0;

/// 灯熄灭时的颜色：深灰。不亮的时候它就只是一个小圆点，不参与表达方向。
const LAMP_OFF: Color32 = Color32::from_rgb(0x45, 0x45, 0x45);

/// 方向灯的脉冲宽度（毫秒）。数据每秒来一次，所以节奏就是「一秒一滴」；
/// 亮得短（约三分之一秒）才像二极管，亮满一秒就变成常亮指示灯了。
const BLINK_MS: f32 = 380.0;

// 连接终端的 Matrix 配色：黑底荧光绿。三档亮度区分「数据 / 端口 / 状态」，
// 全用同一档会糊成一片，全是亮绿又刺眼。
const MATRIX: Color32 = Color32::from_rgb(0xd7, 0xe3, 0xd7);
const MATRIX_DIM: Color32 = Color32::from_rgb(0x7f, 0x9f, 0x7f);
const MATRIX_BG: Color32 = Color32::from_rgb(0x10, 0x15, 0x10);
const MATRIX_TAB_ON: Color32 = Color32::from_rgb(0x28, 0x36, 0x1e);
/// 终端行 / 方向灯的方向色：上行红、下行绿（跟 UI Demo 对齐）。
const TERM_UP: Color32 = Color32::from_rgb(0xff, 0x9a, 0x8a);
const TERM_DOWN: Color32 = Color32::from_rgb(0x7f, 0xd9, 0x9a);

/// 列表的排序方式。Flow 是采集端给的顺序（按累计流量），也是默认。
#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
enum SortBy {
    #[default]
    Flow,
    Name,
    Rate,
}

/// 主视图：网络页 / 传感器页。
#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
enum ViewKind {
    #[default]
    Network,
    Sensors,
    Privacy,
}

/// 按进程账户筛选。账户口径比厂商更客观：
/// SYSTEM / LOCAL SERVICE / NETWORK SERVICE / NT SERVICE\* 算系统，
/// 当前登录用户算用户，其余非系统进程算应用。
#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
enum OwnerFilter {
    #[default]
    All,
    System,
    User,
    App,
}

impl OwnerFilter {
    fn matches(self, a: &AppNet) -> bool {
        match self {
            OwnerFilter::All => true,
            OwnerFilter::System => is_system_account(&a.user),
            OwnerFilter::User => a.mine,
            // 应用 = 所有非系统进程（当前用户和其他用户的应用都算）。
            OwnerFilter::App => !is_system_account(&a.user),
        }
    }
}

fn is_system_account(user: &str) -> bool {
    let u = user.trim().to_ascii_lowercase();
    // 受保护进程读不到 token 时 user 为空，绝大多数是 SYSTEM；归系统比归第三方更不容易误导。
    u.is_empty()
        || u == "system"
        || u.ends_with("\\system")
        || u.contains("local service")
        || u.contains("network service")
        || u.starts_with("nt service\\")
        || u.starts_with("nt authority\\")
}

/// 终端里显示/排序的一个方向（上行或下行）。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Dir {
    Up,
    Down,
}

/// 终端里连接的显示方向开关：上行 / 下行各自独立，至少保留一个。
/// Demo 里两盏方向灯能同时亮；关掉一盏就只看另一个方向。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct ConnDirs {
    up: bool,
    down: bool,
}

impl Default for ConnDirs {
    fn default() -> Self {
        Self { up: true, down: true }
    }
}

impl ConnDirs {
    /// 点方向灯：翻转那一边；要是会把最后一边也关掉就返回 None（拒绝）。
    fn toggle(self, d: Dir) -> Option<Self> {
        let mut next = self;
        match d {
            Dir::Up => next.up = !next.up,
            Dir::Down => next.down = !next.down,
        };
        (next.up || next.down).then_some(next)
    }
}

/// 连接区当前看的是哪一组。
#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
enum ConnTab {
    #[default]
    Tcp,
    Udp,
}

/// 表格一行/表头的列布局。固定列（类型徽标/端口/上行/下行/带宽）写死，
/// 弹性列（名字/厂商/用户/波形）按 Demo 的 fr 比例分剩余宽度。
#[derive(Clone, Copy, Debug)]
struct Cols {
    kind_x: f32,
    name_w: f32,
    vendor_w: f32,
    user_w: f32,
    port_w: f32,
    up_w: f32,
    down_w: f32,
    bw_w: f32,
    wave_w: f32,
    /// 各列左缘（相对表内容左缘）。
    name_x: f32,
    vendor_x: f32,
    user_x: f32,
    port_x: f32,
    up_x: f32,
    down_x: f32,
    bw_x: f32,
    wave_x: f32,
}

fn layout_cols(avail: f32) -> Cols {
    const GAP: f32 = 8.0;
    const PAD: f32 = 14.0;
    const KIND: f32 = 38.0;
    const PORT: f32 = 60.0;
    const UP: f32 = 72.0;
    const DOWN: f32 = 72.0;
    const BW: f32 = 80.0;

    let fixed = KIND + PORT + UP + DOWN + BW + 8.0 * GAP + 2.0 * PAD;
    let budget = (avail - fixed).max(0.0);

    // 弹性列：名字 / 厂商 / 用户 / 波形。先保证各列下限，剩余再按 fr 加给各列；
    // 窄到连下限都放不下时，按各自下限等比缩，保证永不溢出。
    let mins = [130.0_f32, 56.0, 56.0, 72.0];
    let frs = [2.3_f32, 0.8, 0.75, 1.2];
    let min_sum: f32 = mins.iter().sum();
    let fr_sum: f32 = frs.iter().sum();
    let widths: [f32; 4] = if budget >= min_sum {
        let extra = budget - min_sum;
        [
            mins[0] + extra * frs[0] / fr_sum,
            mins[1] + extra * frs[1] / fr_sum,
            mins[2] + extra * frs[2] / fr_sum,
            mins[3] + extra * frs[3] / fr_sum,
        ]
    } else {
        [
            mins[0] / min_sum * budget,
            mins[1] / min_sum * budget,
            mins[2] / min_sum * budget,
            mins[3] / min_sum * budget,
        ]
    };

    let mut x = PAD + KIND + GAP;
    let name_x = x;
    x += widths[0] + GAP;
    let vendor_x = x;
    x += widths[1] + GAP;
    let user_x = x;
    x += widths[2] + GAP;
    let port_x = x;
    x += PORT + GAP;
    let up_x = x;
    x += UP + GAP;
    let down_x = x;
    x += DOWN + GAP;
    let bw_x = x;
    x += BW + GAP;
    let wave_x = x;

    Cols {
        kind_x: PAD,
        name_w: widths[0],
        vendor_w: widths[1],
        user_w: widths[2],
        port_w: PORT,
        up_w: UP,
        down_w: DOWN,
        bw_w: BW,
        wave_w: widths[3],
        name_x,
        vendor_x,
        user_x,
        port_x,
        up_x,
        down_x,
        bw_x,
        wave_x,
    }
}

pub struct Sentinel {
    helper: Option<Helper>,
    snap: Snapshot,
    /// 当前主视图：网络页 / 传感器页
    view: ViewKind,
    /// 每应用的上行/长连接界面偏好（Demo 对齐：允许上传、上行限速、长连接开关）
    priv_ui: HashMap<String, PrivUi>,
    last_prompt_id: Option<u64>,
    waves: HashMap<String, Wave>,
    selected: Option<String>,
    status: String,
    /// 详情卡是否展开。右上角的叉关掉它，列表就占满整宽。
    detail_open: bool,
    /// 「关闭进程」的二次确认：(应用 key, 到期时刻)。3 秒内不再点就失效。
    kill_confirm: Option<(String, std::time::Instant)>,
    /// 采集器挂了之后的自动重连：下次尝试时刻与已试次数（退避用）。
    reconnect_at: Option<std::time::Instant>,
    reconnect_tries: u32,
    /// 搜索词：匹配应用名 / 厂商 / 用户名（大小写不敏感）。
    query: String,
    /// 只显示当前有流量的（速率 > 0）
    only_active: bool,
    /// 按进程账户筛选：全部 / 系统 / 用户 / 应用
    owner: OwnerFilter,
    /// 只显示正在监听敏感端口的应用
    only_sensitive: bool,
    /// 标题里的域名这一刻是否被悬停（用来决定它的颜色）
    link_hot: bool,
    /// 终端连接的显示方向（上行/下行各自独立开关，至少保留一个）
    conn_dirs: ConnDirs,
    /// 列表按什么排序（点表头切换；Flow 是采集端给的顺序）
    sort_by: SortBy,
    /// 「带宽」排序冻结下来的顺序：key → 点表头那一刻的带宽。
    /// 排序键必须单调，否则每秒重排，用户点按钮时那一行已经移位了
    /// （本项目踩过：点击落到了已经移到该位置的其他行）。
    rate_order: HashMap<String, f64>,
    last_snap_ts: u64,
    /// 最近一次操作的结果，显示在底部，别让人猜「点下去到底成没成」。
    notice: Option<(String, Color32)>,
    /// 用户自己点过/按过方向键选行之后，就不再自动跟第一行。
    user_picked: bool,
    /// QA 用：固定选中某个应用名（不设就走「跟第一行」）。
    pinned: Option<String>,
    /// 全机合计流量。跟每个应用各存一份不同：这里是所有应用求和，
    /// 画成表头上方那条总览波形。
    total: Wave,
    /// 连接区当前页签（tcp / udp）。
    conn_tab: ConnTab,
    /// 托盘菜单发来的命令。None = 没有托盘（桌面不支持 SNI / Shell_NotifyIcon）。
    tray: Option<crate::tray::Tray>,
    /// 真的要退出（来自托盘菜单）。关窗口默认只是收到托盘。
    quitting: bool,
    /// QA：到这个时刻自动隐藏一次用户界面（FWMON_QA_HIDE=秒数）
    qa_hide_at: Option<std::time::Instant>,
    /// QA：`FWMON_QA_MINI=1` 时到这个时刻收成火柴盒形态（延后几秒，让窗口先稳定，
    /// 否则量到的外框还是窗口刚创建时的值）。走的是和标题栏按钮同一条 enter_mini。
    qa_box_at: Option<std::time::Instant>,
    /// QA：火柴盒形态下到点自动切回大窗（走的是和点图标同一条 leave_mini）
    qa_back_at: Option<std::time::Instant>,
    /// QA：`FWMON_QA_QUIT=<秒>` 到点走托盘退出的同一条路径（量退出耗时、抓卡住的栈）。
    qa_quit_at: Option<std::time::Instant>,
    /// QA：`FWMON_QA_SHOT=<路径>` 用 egui 自带截图，把稳定后的一帧存成 PNG 再退出。
    /// 不依赖屏幕拷贝，窗口被别的窗口盖住也照拍不误。
    qa_shot_path: Option<String>,
    qa_shot_requested: bool,
    /// 到点才请求截图：等 1x 缩放、字体加载和窗口尺寸都稳定下来。
    qa_shot_at: Option<std::time::Instant>,
    /// 标题栏左侧的应用图标。第一次画时解码，之后复用同一个纹理。
    icon_tex: Option<egui::TextureHandle>,
    /// 进程图标缓存：exe 路径 → 纹理。`None` 表示提取失败（不再重试），退回占位图标。
    app_icons: HashMap<String, Option<egui::TextureHandle>>,
    /// 上行灯 / 下行灯最近一次「看到数据」的时刻。None = 这段时间没动过。
    up_blink: Option<std::time::Instant>,
    down_blink: Option<std::time::Instant>,
    /// 演示模式下波形滚动的下一个节拍：到点就推进一帧，模拟真实流量。
    demo_wave_at: Option<std::time::Instant>,
    /// 演示模式下推灯的下一个节拍（1 秒一次，跟真实快照节奏一致）。
    demo_blink_at: Option<std::time::Instant>,
    /// 演示模式下终端滚动的下一个节拍（900ms 一条，模拟 Demo 的 startTermSim）。
    demo_term_at: Option<std::time::Instant>,
    /// QA：把灯钉在某个亮度上（FWMON_QA_BLINK=0.3~1），静态截图才能核对灯长什么样。
    /// 0 = 正常行为，按真实数据闪。
    blink_fixed: f32,
    /// 当前是不是火柴盒形态（同一个窗口缩到 208×88）。
    mini_mode: bool,
    /// 进火柴盒之前的大窗尺寸，切回来时还原。
    big_size: Option<egui::Vec2>,
    /// 进火柴盒之前的窗口外框位置：缩小时按它的右下角对齐，弹回时也回到原位。
    big_outer: Option<egui::Rect>,
    /// 火柴盒是否钉在最上层（右上角图钉）。默认钉住——小窗就是拿来余光看的，被盖住就没意义。
    mini_pinned: bool,
    /// 火柴盒自己维护的窗口位置。X11 下 `outer_rect` 不会随窗口移动实时更新，
    /// 光靠它算位移会拖不动/乱跳，所以位置由我们记着。
    mini_pos: Option<egui::Pos2>,
    /// 上一帧按下了拖动，这一帧发 StartDrag。
    /// 为什么要隔一帧：egui-winit 处理 `StartDrag` 时有 `window.has_focus()` 前提，
    /// 而图钉（置顶）打开后窗口往往不在焦点上；先发 `Focus`，下一帧它才真的开始拖。
    mini_drag_pending: bool,
    /// DWM 边框/圆角当前是否已经是火柴盒样式；只在进出火柴盒时改一次。
    mini_chrome_applied: bool,
    /// 每个应用「最近 60 秒新建了多少连接」的滚动窗口。
    /// 单看一秒抖动太大（一次请求要连 4 个地址就是 4），一分钟窗口才读得出趋势。
    conn_rings: std::collections::HashMap<String, crate::model::ConnRing>,
}

/// 用户点关闭时该怎么处理
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CloseAction {
    /// 摘规则、退采集器、真的结束进程
    Exit,
    /// 收进托盘，采集和拦截继续
    Hide,
}

#[derive(Clone, Copy, Debug)]
struct PrivUi {
    upload_allowed: bool,
    upload_limit: Option<u32>,
    long_conn: bool,
}

impl Default for PrivUi {
    fn default() -> Self {
        Self { upload_allowed: true, upload_limit: None, long_conn: true }
    }
}

#[derive(Default)]
struct Wave {
    up: Vec<f64>,
    down: Vec<f64>,
}

/// 推一个采样点，滚出窗口的丢掉。每个应用和全机合计共用这一个口径。
fn push_point(w: &mut Wave, up: f64, down: f64) {
    w.up.push(up);
    w.down.push(down);
    if w.up.len() > WAVE_LEN {
        let cut = w.up.len() - WAVE_LEN;
        w.up.drain(..cut);
    }
    if w.down.len() > WAVE_LEN {
        let cut = w.down.len() - WAVE_LEN;
        w.down.drain(..cut);
    }
}

/// 到服务的连接。服务没安装/没启动时 connect 返回错误，界面按退避重试。
struct Helper {
    writer: File,
    rx: Receiver<String>,
}

impl Helper {
    fn connect() -> Result<Self, String> {
        let link = crate::client::connect()?;
        Ok(Self {
            writer: link.writer,
            rx: link.rx,
        })
    }

    fn send(&mut self, cmd: &Cmd) -> Result<(), String> {
        crate::client::send(&mut self.writer, cmd)
    }
}

impl Sentinel {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        theme::install(&cc.egui_ctx);
        // FWMON_SELECT=<应用名> 启动就选中它，截图核对用。
        let pinned = std::env::var("FWMON_SELECT").ok().filter(|s| !s.is_empty());
        // QA：FWMON_QA_MINI=1 时开局就是火柴盒形态（用来验证切换，不用人点按钮）
        let qa_box = std::env::var("FWMON_QA_MINI").ok().as_deref() == Some("1");
        // QA：FWMON_QA_QUIT=<秒> 到点走托盘退出的同一条路径
        let qa_quit_at = std::env::var("FWMON_QA_QUIT")
            .ok()
            .and_then(|v| v.parse::<f32>().ok())
            .map(|secs| std::time::Instant::now() + std::time::Duration::from_secs_f32(secs));
        // QA：FWMON_DEMO=1 时塞 Demo 假数据，不连服务，用来做像素级对齐截图。
        let demo = std::env::var("FWMON_DEMO").ok().as_deref() == Some("1");
        // FWMON_DEMO_NOMODAL=1：和 Demo 的 ?modal=0 一样，压掉授权弹窗（截图网络页基线用）。
        let demo_nomodal = std::env::var("FWMON_DEMO_NOMODAL").ok().as_deref() == Some("1");
        let (helper, status) = if demo {
            (None, "演示数据".to_string())
        } else {
            match Helper::connect() {
                Ok(h) => (Some(h), "正在连接服务…".to_string()),
                Err(e) => (None, e),
            }
        };
        // 服务没装/没启动时，界面自己按退避重试，不能只靠用户点「重连」。
        let reconnect_at = if demo {
            None
        } else {
            helper
                .is_none()
                .then(|| std::time::Instant::now() + Duration::from_secs(1))
        };
        let snap = if demo {
            let mut s = crate::demo::demo_snapshot();
            if demo_nomodal {
                s.consent = None;
            }
            s
        } else {
            Snapshot::default()
        };
        let start_view = match std::env::var("FWMON_QA_VIEW").ok().as_deref() {
            Some("sensors") => ViewKind::Sensors,
            Some("privacy") => ViewKind::Privacy,
            _ => ViewKind::Network,
        };
        let mut this = Self {
            pinned,
            helper,
            snap,
            view: start_view,
            priv_ui: HashMap::new(),
            last_prompt_id: None,
            waves: HashMap::new(),
            selected: None,
            status,
            detail_open: true,
            kill_confirm: None,
            reconnect_at,
            reconnect_tries: 0,
            query: String::new(),
            only_active: false,
            owner: OwnerFilter::All,
            only_sensitive: false,
            link_hot: false,
            conn_dirs: ConnDirs::default(),
            sort_by: SortBy::default(),
            rate_order: HashMap::new(),
            last_snap_ts: 0,
            notice: None,
            user_picked: false,
            total: Wave::default(),
            conn_tab: ConnTab::default(),
            tray: None,
            quitting: false,
            qa_box_at: qa_box
                .then(|| std::time::Instant::now() + std::time::Duration::from_secs(4)),
            qa_back_at: None,
            qa_quit_at,
            qa_hide_at: std::env::var("FWMON_QA_HIDE")
                .ok()
                .and_then(|s| s.parse::<f64>().ok())
                .map(|secs| {
                    std::time::Instant::now() + std::time::Duration::from_secs_f64(secs.max(0.0))
                }),
            qa_shot_path: std::env::var("FWMON_QA_SHOT").ok().filter(|s| !s.is_empty()),
            qa_shot_requested: false,
            qa_shot_at: std::env::var("FWMON_QA_SHOT")
                .ok()
                .filter(|s| !s.is_empty())
                .map(|_| std::time::Instant::now() + Duration::from_secs(2)),
            icon_tex: None,
            app_icons: HashMap::new(),
            up_blink: None,
            down_blink: None,
            demo_wave_at: None,
            demo_blink_at: None,
            demo_term_at: None,
            blink_fixed: std::env::var("FWMON_QA_BLINK")
                .ok()
                .and_then(|s| s.parse::<f32>().ok())
                .filter(|v| (0.0..=1.0).contains(v) && *v > 0.0)
                .unwrap_or(0.0),
            conn_rings: std::collections::HashMap::new(),
            mini_mode: false,
            big_size: None,
            big_outer: None,
            mini_pinned: true,
            mini_pos: None,
            mini_drag_pending: false,
            mini_chrome_applied: false,
        };
        if demo {
            let snap = this.snap.clone();
            // 总览 + 每行心电都填上 Demo 的波形，别让图看起来是空的。
            let (tu, td) = crate::demo::total_wave();
            this.total.up = tu;
            this.total.down = td;
            for a in &snap.apps {
                if let Some(w) = crate::demo::app_wave(&a.name) {
                    let wave = this.waves.entry(a.key.clone()).or_default();
                    wave.up = w;
                    wave.down = vec![0.0; wave.up.len()];
                }
            }
            // Demo 默认选中被拦截的 notepad.exe，跟 HTML 的 selectedId:'ime'（被拦截示例）一致。
            if let Some(ime) = snap.apps.iter().find(|a| a.name == "notepad.exe") {
                this.selected = Some(ime.key.clone());
                this.user_picked = true;
            }
        }
        this
    }

    /// 测试用：不连采集器，直接塞一份快照进来跑帧。
    #[cfg(test)]
    pub(crate) fn for_test(snap: Snapshot) -> Self {
        Self {
            helper: None,
            snap,
            view: ViewKind::Network,
            priv_ui: HashMap::new(),
            last_prompt_id: None,
            waves: HashMap::new(),
            selected: None,
            status: String::new(),
            detail_open: true,
            kill_confirm: None,
            reconnect_at: None,
            reconnect_tries: 0,
            query: String::new(),
            only_active: false,
            owner: OwnerFilter::All,
            only_sensitive: false,
            link_hot: false,
            conn_dirs: ConnDirs::default(),
            sort_by: SortBy::default(),
            rate_order: HashMap::new(),
            last_snap_ts: 0,
            notice: None,
            user_picked: false,
            pinned: None,
            total: Wave::default(),
            conn_tab: ConnTab::default(),
            tray: None,
            quitting: false,
            // 测试里不读环境变量：同一份代码要跑出同样的行为
            qa_hide_at: None,
            qa_box_at: None,
            qa_back_at: None,
            qa_quit_at: None,
            qa_shot_path: None,
            qa_shot_requested: false,
            qa_shot_at: None,
            icon_tex: None,
            app_icons: HashMap::new(),
            up_blink: None,
            down_blink: None,
            demo_wave_at: None,
            demo_blink_at: None,
            demo_term_at: None,
            // 测试里不读环境变量：同一份代码要跑出同样的行为
            blink_fixed: 0.0,
            conn_rings: std::collections::HashMap::new(),
            // 测试基线：不是火柴盒形态（大窗）。关窗行为的断言只看这个字段。
            mini_mode: false,
            big_size: None,
            big_outer: None,
            mini_pinned: true,
            mini_pos: None,
            mini_drag_pending: false,
            mini_chrome_applied: false,
        }
    }

    /// 托盘起好了，把命令通道接进来。
    pub fn attach_tray(&mut self, tray: Option<crate::tray::Tray>) {
        self.tray = tray;
    }

    /// 关窗口该干什么。有托盘就收进去，没托盘只能退出——
    /// 否则用户关了窗口却找不到任何入口回来。
    fn close_action(&self) -> CloseAction {
        // 浮窗在的时候，关主窗口**一律**只是收起。
        //
        // 原来的判断是「没有托盘就当成真退出」——在浮窗出现之前这是对的（没托盘就没办法把窗口叫回来）。
        // 但浮窗本身就是「哨兵还在跑」的可见证据，此时点 × 却把整个防护关掉，等于骗人。
        // 真要退出：浮窗右键 →「退出天网哨兵」，或托盘菜单，或 Ctrl+Q。
        if self.quitting {
            CloseAction::Exit
        } else if self.tray.is_some() || self.mini_mode {
            CloseAction::Hide
        } else {
            CloseAction::Exit
        }
    }

    /// 处理托盘菜单与「第二个实例叫你」的信号。
    /// 火柴盒要显示的数据。全部从已有状态取：`self.total` 是全机波形，`self.snap.apps` 是当前应用。
    fn mini_data(&self) -> crate::mini::MiniData {
        let up_now = self.total.up.last().copied().unwrap_or(0.0);
        let down_now = self.total.down.last().copied().unwrap_or(0.0);
        // 最忙那个只看真在传的（≥1 B/s），否则 30 个应用里会挑出个 0.4 B/s 的当"最忙"
        let top = self
            .snap
            .apps
            .iter()
            .filter(|a| a.bps() >= 1.0)
            .max_by(|a, b| a.bps().total_cmp(&b.bps()));
        // 上下行共用峰值归一化：各归一各的会让 1 KB/s 和 10 MB/s 都顶到天花板，没法比
        let (wave_up, wave_down) = crate::mini::normalize_pair(&self.total.up, &self.total.down);
        crate::mini::MiniData {
            up_bps: up_now,
            down_bps: down_now,
            top_name: top.map(|a| a.name.clone()).unwrap_or_default(),
            top_bps: top.map(|a| a.bps()).unwrap_or(0.0),
            top_is_down: top.map(|a| a.down_bps >= a.up_bps).unwrap_or(true),
            wave_up,
            wave_down,
            blocked: self.snap.rule_count as u64,
        }
    }

    /// 收成火柴盒：**同一个窗口**缩到 208×88。
    ///
    /// 为什么不用第二个窗口（三条都是踩出来的）：
    /// - Wayland 下独立窗口不能定位、不能置顶（协议层没有这两个能力），会被任何原生窗口盖住；
    /// - egui + wgpu 在多 viewport 下字体图集会越界，直接 panic；
    /// - 独立窗口的 `Minimized(false)` 还原不可靠，切回大窗时可能只剩空白。
    ///   缩放同一个窗口之后，这三个问题一起消失——窗口尺寸在 Wayland 是允许改的。
    fn enter_mini(&mut self, ctx: &egui::Context) {
        if self.mini_mode {
            return;
        }
        let outer = ctx.input(|i| i.viewport().outer_rect);
        self.big_outer = outer;
        self.big_size = ctx.input(|i| i.viewport().inner_rect.map(|r| r.size()));
        self.mini_mode = true;
        eprintln!(
            "收进火柴盒：缩到 {}x{}，原外框 {:?}",
            crate::mini::W,
            crate::mini::H,
            outer.map(|r| (r.min.x, r.min.y, r.width(), r.height()))
        );
        // 必须先放宽最小尺寸：启动时 min 是 980×520，不放开缩不到 208×88
        ctx.send_viewport_cmd(egui::ViewportCommand::MinInnerSize(egui::vec2(
            crate::mini::W,
            crate::mini::H,
        )));
        ctx.send_viewport_cmd(egui::ViewportCommand::MaxInnerSize(egui::vec2(
            crate::mini::W,
            crate::mini::H,
        )));
        ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(egui::vec2(
            crate::mini::W,
            crate::mini::H,
        )));
        // 缩完直接贴系统工作区的右下角，而不是跟着原大窗的位置。
        // 工作区排除了任务栏；留 12px 呼吸位，和详情卡的内边距同一套节奏。
        const EDGE: f32 = 12.0;
        let target = match crate::platform::work_area_bottom_right() {
            Some((right, bottom)) => egui::pos2(
                right - crate::mini::W - EDGE,
                bottom - crate::mini::H - EDGE,
            ),
            None => {
                // API 失败时退回 egui 报的显示器尺寸，不原地缩小。
                let mon = ctx.input(|i| {
                    i.viewport()
                        .monitor_size
                        .unwrap_or_else(|| egui::vec2(1920.0, 1080.0))
                });
                eprintln!("收进火柴盒：拿不到系统工作区，按显示器右下角兜底");
                egui::pos2(mon.x - crate::mini::W - EDGE, mon.y - crate::mini::H - EDGE)
            }
        };
        eprintln!("收进火柴盒：挪到 ({}, {})", target.x, target.y);
        self.mini_pos = Some(target);
        ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(target));
        if self.mini_pinned {
            ctx.send_viewport_cmd(egui::ViewportCommand::WindowLevel(
                egui::WindowLevel::AlwaysOnTop,
            ));
        }
    }

    /// 从火柴盒弹回大窗。
    fn leave_mini(&mut self, ctx: &egui::Context) {
        if !self.mini_mode {
            return;
        }
        self.mini_mode = false;
        let size = self.big_size.unwrap_or(egui::vec2(1180.0, 720.0));
        eprintln!("弹回大窗：窗口还原到 {}x{}", size.x, size.y);
        ctx.send_viewport_cmd(egui::ViewportCommand::MaxInnerSize(egui::vec2(
            10000.0, 10000.0,
        )));
        ctx.send_viewport_cmd(egui::ViewportCommand::MinInnerSize(egui::vec2(
            980.0, 520.0,
        )));
        ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(size));
        // 弹回原位：小窗贴着右下角，不同时挪回去会变成「大窗出现在右下角」
        if let Some(r) = self.big_outer {
            ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(r.min));
        }
        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        // 大窗不该钉在最上层
        ctx.send_viewport_cmd(egui::ViewportCommand::WindowLevel(
            egui::WindowLevel::Normal,
        ));
    }

    /// 火柴盒形态下的一帧：只画那三行。
    fn draw_mini(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        if self.mini_drag_pending {
            self.mini_drag_pending = false;
            ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
        }
        let data = self.mini_data();
        let mut back = false;
        let mut drag_pending = false;
        let mut moved_to: Option<egui::Pos2> = None;
        egui::CentralPanel::no_frame()
            // 火柴盒不要外框：整块就是内容，深色底直接贴到窗口边。
            .frame(Frame::NONE.fill(crate::mini::MINI_BG))
            .show(ui, |ui| {
                let full = ui.max_rect();
                let rect = full.shrink(9.0);
                // 无边框小窗没有标题栏，整块都可拖
                let drag = ui.interact(
                    full,
                    ui.id().with("mini_drag"),
                    if self.mini_pinned {
                        Sense::hover()
                    } else {
                        Sense::click_and_drag()
                    },
                );
                // 拖动：自己搬窗口四个理由——
                //   `ViewportCommand::StartDrag` 有 `has_focus()` 前提，图钉（置顶）一开就拿不到焦点，
                //   命令被静默丢弃，表现是「钉住之后拖不动」；
                //   而 `outer_rect` 在 X11 下不随窗口移动实时更新，拿它算位移会拖不动或乱跳。
                // 所以用「拖动起点 + 累计位移」：起点自己记，位移用 egui 给的累积值。
                // 钉住 = 位置锁定：此时整窗不响应拖动（Sense::hover 而不是 click_and_drag），
                // 想挪位置先点图钉解开。这样"钉住"就有了明确的物理含义，
                // 而不是一个只管层级、拖一下就跑掉的开关。
                // 未钉住时的拖动交给窗口系统（xdg_toplevel.move / _NET_WM_MOVERESIZE）。
                //
                // 自己搬窗口不行：窗口一移动，指针相对窗口的位置马上变了，egui 认为指针已经
                // 离开控件、drag 当场中断——表现就是「拖不动」或者「动一下就撒手」。
                // StartDrag 由窗口系统 grab 指针，没有这个问题；唯一的前提是窗口要有焦点，
                // 所以先发 Focus，下一帧再发 StartDrag（见 draw_mini 开头）。
                if drag.drag_started() && self.mini_pinned {
                    eprintln!("钉子钉着，拖动被禁用（先点右上角图钉解开）");
                }
                if drag.drag_started() && !self.mini_pinned {
                    eprintln!("拖动开始");
                    ui.ctx().send_viewport_cmd(egui::ViewportCommand::Focus);
                    drag_pending = true;
                }
                if drag.drag_stopped() {
                    eprintln!(
                        "拖动结束，窗口位置 {:?}",
                        ui.ctx().input(|i| i.viewport().outer_rect).map(|r| r.min)
                    );
                    // 记下系统挪到的位置，下次进入火柴盒前做基准
                    if let Some(r) = ui.ctx().input(|i| i.viewport().outer_rect) {
                        moved_to = Some(r.min);
                    }
                }
                let exp = ui.interact(
                    crate::mini::expand_rect(rect),
                    ui.id().with("expand"),
                    Sense::click(),
                );
                if exp.hovered() {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                }
                if exp.clicked() {
                    eprintln!("火柴盒：点了右上角的展开图标");
                    back = true;
                }
                let pin = ui.interact(
                    crate::mini::pin_rect(rect),
                    ui.id().with("pin"),
                    Sense::click(),
                );
                if pin.hovered() {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                }
                if pin.clicked() {
                    self.mini_pinned = !self.mini_pinned;
                    eprintln!("火柴盒：置顶{}", if self.mini_pinned { "开" } else { "关" });
                    ui.ctx()
                        .send_viewport_cmd(egui::ViewportCommand::WindowLevel(
                            if self.mini_pinned {
                                egui::WindowLevel::AlwaysOnTop
                            } else {
                                egui::WindowLevel::Normal
                            },
                        ));
                }
                // 键盘兜底：小窗有焦点时按 Esc 也能回去
                if ui.ctx().input(|i| i.key_pressed(egui::Key::Escape)) {
                    eprintln!("火柴盒：按了 Esc");
                    back = true;
                }
                // 左上角 LOGO 用真实图标纹理（懒加载，跟标题栏同一张）。
                if self.icon_tex.is_none() {
                    self.icon_tex = Some(load_app_icon(ui.ctx()));
                }
                crate::mini::paint(
                    ui,
                    rect,
                    &data,
                    exp.hovered(),
                    pin.hovered(),
                    self.mini_pinned,
                    self.icon_tex.as_ref(),
                );
            });
        if drag_pending {
            self.mini_drag_pending = true;
        }
        if let Some(p) = moved_to {
            self.mini_pos = Some(p);
        }
        if back {
            self.leave_mini(&ctx);
        }
    }

    /// 收进托盘：清掉波形历史，再把工作集让给系统。
    /// 快照/规则/选中项保留，恢复窗口后不需要重新连接服务。
    fn drop_ui_for_background(&mut self) {
        self.icon_tex = None;
        self.waves.clear();
        self.conn_rings.clear();
        self.rate_order.clear();
        self.total = Wave::default();
        crate::platform::trim_working_set();
    }

    /// 火柴盒进出时切换 DWM 边框/圆角；只在状态变化时调用一次。
    fn sync_mini_chrome(&mut self, frame: &eframe::Frame) {
        if self.mini_chrome_applied == self.mini_mode {
            return;
        }
        let Some(hwnd) = native_hwnd(frame) else {
            return;
        };
        crate::platform::set_mini_window_chrome(hwnd, self.mini_mode);
        self.mini_chrome_applied = self.mini_mode;
    }

    fn handle_tray(&mut self, ctx: &egui::Context) {
        use crate::tray::TrayCmd;

        // 另一个实例启动时发的 SIGUSR1：把窗口叫回来
        if crate::tray::take_wake() {
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
            ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        }

        // 先把命令收出来，别在持有 self.tray 借用的时候调 &mut self 的方法
        let mut cmds = Vec::new();
        if let Some(tray) = self.tray.as_ref() {
            if let Some(rx) = tray.receiver() {
                for _ in 0..8 {
                    match rx.try_recv() {
                        Ok(c) => cmds.push(c),
                        Err(_) => break,
                    }
                }
            }
        }
        for cmd in cmds {
            match cmd {
                TrayCmd::Show => {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                    ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                    ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                }
                TrayCmd::Quit => self.quit_from_tray(ctx),
            }
        }
    }

    /// 走托盘「退出」的同一串动作：退出测时、抓栈定位都靠这条路径。
    /// 提成方法是为了 QA 旋钮能原样复用，不复制一份逻辑出来。
    fn quit_from_tray(&mut self, ctx: &egui::Context) {
        eprintln!("退出：开始（断开服务连接，再关窗口）");
        let t0 = std::time::Instant::now();
        self.quitting = true;
        self.shutdown();
        eprintln!("退出：已通知服务断开，用时 {:?}", t0.elapsed());
        crate::tray::shutdown_tray();
        // Windows 的图标挂在 Tray 句柄上，drop 掉它 Shell_NotifyIcon 才会摘图标。
        self.tray = None;
        eprintln!("退出：托盘已处理，用时 {:?}", t0.elapsed());
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        eprintln!("退出：已发 Close，用时 {:?}", t0.elapsed());
    }

    /// 真退出：断开与服务的连接。服务继续跑，拦截规则保持生效。
    fn shutdown(&mut self) {
        if let Some(h) = self.helper.as_mut() {
            let _ = h.send(&Cmd::Quit);
        }
    }

    pub fn draw(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        self.pump(&ctx);
        self.expire_blink();
        self.try_reconnect();
        // 演示模式没有真实快照，就按 1 秒节奏推一次灯，让灯跟着 demo 数据的
        // 连接流量走（跟真实模式同一套 update_blink：有流量的方向才亮）。
        if self.helper.is_none() && self.snap.privileged {
            let now = std::time::Instant::now();
            if self.demo_blink_at.is_none_or(|at| now >= at) {
                self.demo_blink_at = Some(now + Duration::from_secs(1));
                self.update_blink();
            }
        }
        // 演示模式波形滚动：每 400ms 推一帧，模拟真实流量的走带（否则图是死的）。
        if self.helper.is_none() && self.snap.privileged {
            let now = std::time::Instant::now();
            if self.demo_wave_at.is_none_or(|at| now >= at) {
                self.demo_wave_at = Some(now + Duration::from_millis(400));
                self.demo_push_wave();
            }
        }
        // 演示模式终端滚动：每 900ms 给选中应用加一条新连接（封顶 8 条），
        // 模拟 Demo 的 startTermSim，有数据就一直滚、不停滞。
        if self.helper.is_none() && self.snap.privileged {
            let now = std::time::Instant::now();
            if self.demo_term_at.is_none_or(|at| now >= at) {
                self.demo_term_at = Some(now + Duration::from_millis(900));
                self.demo_push_term();
            }
        }
        // QA：到点用 egui 自带截图存一帧再退出（比屏幕拷贝可靠，不怕被别的窗口挡住）。
        if let Some(path) = self.qa_shot_path.clone() {
            if self.qa_shot_requested {
                if let Some(img) = take_screenshot(&ctx) {
                    save_png(&path, &img);
                    self.qa_shot_path = None;
                    self.quit_from_tray(&ctx);
                }
            } else if self.qa_shot_at.is_none_or(|at| std::time::Instant::now() >= at) {
                self.qa_shot_requested = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(egui::UserData::default()));
            }
        }
        // QA：到点走托盘「退出」的同一条路径，用来量退出耗时、抓卡住的栈
        if let Some(at) = self.qa_quit_at {
            if std::time::Instant::now() >= at {
                self.qa_quit_at = None;
                self.quit_from_tray(&ctx);
            }
        }
        // QA：到点自动切回，验证「火柴盒 → 大窗」这条路径
        if let Some(at) = self.qa_back_at {
            if std::time::Instant::now() >= at {
                self.qa_back_at = None;
                eprintln!("QA：到点自动切回大窗");
                self.leave_mini(&ctx);
            }
        }
        // 火柴盒形态：只画那三行，其余区块一律不画
        if self.mini_mode {
            self.draw_mini(ui);
            return;
        }
        self.handle_keys(ui);
        self.title_bar(ui);
        if self.view == ViewKind::Sensors {
            self.bottom_bar(ui);
            self.sensors_view(ui);
        } else if self.view == ViewKind::Privacy {
            self.bottom_bar(ui);
            egui::CentralPanel::no_frame()
                .frame(Frame::NONE.fill(theme::BG))
                .show(ui, |ui| self.privacy_view(ui));
        } else {
            self.top_bar(ui);
            self.bottom_bar(ui);
            self.detail(ui);
            egui::CentralPanel::no_frame()
                .frame(Frame::NONE.fill(theme::BG))
                .show(ui, |ui| self.table(ui));
        }
        // 放在最后：这层拖拽把手要盖在内容之上才收得到边缘的按下
        self.resize_edges(ui);
        self.consent_modal(&ctx);
        // 灯在闪时 20fps 就够（380ms 的脉冲不会跳格）；不闪时 1fps——
        // 数据本来就是一秒一帧，没必要时钟每秒醒四次。
        let ms = if self.up_blink.is_some() || self.down_blink.is_some() {
            50
        } else {
            1000
        };
        ctx.request_repaint_after(Duration::from_millis(ms));
    }

    fn pump(&mut self, ctx: &egui::Context) {
        let mut got = false;
        let mut lines: Vec<String> = Vec::new();
        let mut gone = false;
        if let Some(h) = self.helper.as_mut() {
            loop {
                match h.rx.try_recv() {
                    Ok(line) => lines.push(line),
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        gone = true;
                        break;
                    }
                }
            }
        }
        for line in lines {
            if let Ok(snap) = serde_json::from_str::<Snapshot>(&line) {
                if snap.ts != self.last_snap_ts {
                    self.last_snap_ts = snap.ts;
                    self.push_waves(&snap);
                    // 每秒推进一格「新建连接」窗口；消失的应用顺手清掉，不攒垃圾
                    for a in &snap.apps {
                        self.conn_rings
                            .entry(a.key.clone())
                            .or_default()
                            .push(a.connects_per_sec);
                    }
                    let live: Vec<String> = snap.apps.iter().map(|a| a.key.clone()).collect();
                    self.conn_rings.retain(|k, _| live.contains(k));
                    // 应用退出后，它的波形/排序冻结值也要清掉，否则长跑几天会攒一堆死 key。
                    self.waves.retain(|k, _| live.contains(k));
                    self.rate_order.retain(|k, _| live.contains(k));
                    got = true;
                }
                // helper 是管理员，它的成功/失败界面看不到，只能靠这条通道回传。
                if let Some(n) = &snap.notice {
                    let color = if n.contains("失败") {
                        theme::DANGER
                    } else {
                        theme::OK
                    };
                    self.notice = Some((n.clone(), color));
                }
                self.snap = snap;
            }
        }
        if gone {
            self.helper = None;
            if self.reconnect_at.is_none() {
                self.reconnect_at = Some(std::time::Instant::now() + Duration::from_secs(1));
                self.reconnect_tries = 0;
            }
            self.status = "服务断开，正在重连…".into();
        }
        if got {
            ctx.request_repaint();
            self.update_blink();
        }

        if got {
            // 服务是 SYSTEM，正常时 privileged=true。异常时如实说，
            // 不要让用户以为拦截已经生效。
            self.status = if self.snap.privileged {
                "服务已连接（SYSTEM）：可观测与拦截".to_string()
            } else {
                "已连接，但服务没有权限改 WFP：只能观测".to_string()
            };
        }
        self.sync_selection();
        if let Some(sel) = self.selected.clone() {
            if !self.snap.apps.iter().any(|a| a.key == sel) && !self.waves.contains_key(&sel) {
                self.selected = self.snap.apps.first().map(|a| a.key.clone());
            }
        }
    }

    /// 有新快照时点亮对应的灯。看的是 **terminal 窗体里那几条记录**：
    /// 选中应用、当前页签（tcp / udp）的连接。它们在动，灯才闪。
    fn update_blink(&mut self) {
        if !self.detail_open {
            return; // 没开终端窗体，就没有「记录更新」这回事
        }
        let Some(app) = self
            .selected
            .as_ref()
            .and_then(|k| self.snap.apps.iter().find(|a| &a.key == k))
        else {
            return;
        };
        let (mut up, mut down) = (0.0_f64, 0.0_f64);
        for c in &app.conn_list {
            let in_tab = match self.conn_tab {
                ConnTab::Tcp => c.proto == "tcp",
                ConnTab::Udp => c.proto != "tcp",
            };
            if !in_tab {
                continue;
            }
            up += c.up_bps;
            down += c.down_bps;
        }
        // 1 B/s 以下算「没动」：采样噪声不该让灯一直闪
        let now = std::time::Instant::now();
        if up >= 1.0 {
            self.up_blink = Some(now);
        }
        if down >= 1.0 {
            self.down_blink = Some(now);
        }
    }

    /// 脉冲过完就清掉状态，否则刷新率会一直挂在 60fps。
    fn expire_blink(&mut self) {
        let now = std::time::Instant::now();
        if blink_level(self.up_blink, now) <= 0.0 {
            self.up_blink = None;
        }
        if blink_level(self.down_blink, now) <= 0.0 {
            self.down_blink = None;
        }
    }

    /// 无装饰窗口的边角拖拽。
    ///
    /// 关掉系统装饰后，能不能拖边缘改大小就取决于合成器了（mutter 一般还行，
    /// 但不保证）。这里自己兜一层：只覆盖最外侧 5px，那圈本来就压不到任何控件。
    fn resize_edges(&mut self, ui: &mut Ui) {
        use egui::viewport::ResizeDirection as D;
        let ctx = ui.ctx().clone();
        let s = ui.max_rect();
        const W: f32 = 5.0;
        let spots = [
            (
                Rect::from_min_max(pos2(s.left(), s.top()), pos2(s.left() + W, s.bottom() - W)),
                D::West,
            ),
            (
                Rect::from_min_max(
                    pos2(s.right() - W, s.top()),
                    pos2(s.right(), s.bottom() - W),
                ),
                D::East,
            ),
            (
                Rect::from_min_max(
                    pos2(s.left() + W, s.bottom() - W),
                    pos2(s.right() - W, s.bottom()),
                ),
                D::South,
            ),
            (
                Rect::from_min_max(
                    pos2(s.left(), s.bottom() - W),
                    pos2(s.left() + W, s.bottom()),
                ),
                D::SouthWest,
            ),
            (
                Rect::from_min_max(
                    pos2(s.right() - W, s.bottom() - W),
                    pos2(s.right(), s.bottom()),
                ),
                D::SouthEast,
            ),
        ];
        for (i, (rect, dir)) in spots.into_iter().enumerate() {
            let resp = ui.interact(rect, ui.id().with(("rsz", i)), Sense::drag());
            if resp.hovered() {
                ui.ctx().set_cursor_icon(match dir {
                    D::West | D::East => egui::CursorIcon::ResizeHorizontal,
                    D::South => egui::CursorIcon::ResizeVertical,
                    _ => egui::CursorIcon::ResizeNwSe,
                });
            }
            if resp.drag_started() {
                ctx.send_viewport_cmd(egui::ViewportCommand::BeginResize(dir));
            }
        }
    }

    /// 采集器断了就自己接回来。
    ///
    /// 以前只会把底栏改成「已退出」，数据停在最后一帧——看着像卡死，
    /// 而规则可能还在生效，用户完全不知道。现在按 1/2/4/8…30 秒退避重试。
    fn try_reconnect(&mut self) {
        let Some(at) = self.reconnect_at else { return };
        if std::time::Instant::now() < at {
            return;
        }
        match Helper::connect() {
            Ok(h) => {
                self.helper = Some(h);
                self.reconnect_at = None;
                self.reconnect_tries = 0;
                self.notice = Some(("服务已重新连上".into(), theme::OK));
                self.status = "服务已连接".into();
            }
            Err(e) => {
                self.reconnect_tries = self.reconnect_tries.saturating_add(1);
                let secs = (1u64 << self.reconnect_tries.min(4)).min(30);
                self.reconnect_at = Some(std::time::Instant::now() + Duration::from_secs(secs));
                self.status = format!("服务未连接，{secs} 秒后重试（{e}）");
            }
        }
    }

    /// 决定当前选中哪一行。抽出来是为了能直接测——这里曾经有个 bug：
    /// pinned 旋钮每帧都把选中项按回去，用户点谁都会在下一帧跳回原值。
    fn sync_selection(&mut self) {
        // QA 旋钮只认一次：命中后立刻清空，之后选择权交回用户。
        if let Some(name) = self.pinned.clone() {
            if let Some(a) = self.snap.apps.iter().find(|a| a.name == name) {
                self.selected = Some(a.key.clone());
                self.user_picked = true;
                self.pinned = None;
            }
        }
        // 用户没自己选过时，跟着第一行（列表按累计流量排，第一行就是最活跃的）。
        if !self.user_picked {
            if let Some(first) = self.snap.apps.first() {
                self.selected = Some(first.key.clone());
            }
        }
        if self.selected.is_none() {
            self.selected = self.snap.apps.first().map(|a| a.key.clone());
        }
    }

    fn push_waves(&mut self, snap: &Snapshot) {
        let (mut sum_up, mut sum_down) = (0.0_f64, 0.0_f64);
        for app in &snap.apps {
            sum_up += app.up_bps;
            sum_down += app.down_bps;
            let w = self.waves.entry(app.key.clone()).or_default();
            w.up.push(app.up_bps);
            w.down.push(app.down_bps);
            if w.up.len() > WAVE_LEN {
                let cut = w.up.len() - WAVE_LEN;
                w.up.drain(..cut);
            }
            if w.down.len() > WAVE_LEN {
                let cut = w.down.len() - WAVE_LEN;
                w.down.drain(..cut);
            }
        }
        push_point(&mut self.total, sum_up, sum_down);
    }

    /// 演示模式：推一帧带轻微波动的波形，让总览和每行的心电图动起来。
    /// 用正弦做波动，不引入随机数依赖，形状稳定不抖。
    fn demo_push_wave(&mut self) {
        let t = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as f64 / 1000.0)
            .unwrap_or(0.0);
        let mut sum_up = 0.0_f64;
        let mut sum_down = 0.0_f64;
        for (i, app) in self.snap.apps.iter().enumerate() {
            let up = app.up_bps * (1.0 + 0.18 * (t * 1.3 + i as f64 * 0.7).sin());
            let down = app.down_bps * (1.0 + 0.18 * (t * 1.1 + i as f64 * 0.5).cos());
            sum_up += up;
            sum_down += down;
            let w = self.waves.entry(app.key.clone()).or_default();
            push_point(w, up, down);
        }
        push_point(&mut self.total, sum_up, sum_down);
    }

    /// 演示模式：给选中应用追加一条「仿真连接」，模拟真实终端里新连接不断进来。
    /// 封顶 8 条，旧的滚出去，跟 Demo 的 startTermSim 一致。
    fn demo_push_term(&mut self) {
        let Some(sel) = self.selected.clone() else { return };
        let Some(app) = self.snap.apps.iter_mut().find(|a| a.key == sel) else { return };
        if app.blocked {
            return;
        }
        let t = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0) as usize;
        let ips = [
            "203.0.113.24", "198.51.100.17", "142.250.72.14", "220.196.139.176",
            "104.18.32.7", "151.101.1.69", "185.199.108.133", "23.215.0.136",
        ];
        let remote_ports = [443u16, 80, 8443, 5353, 14013];
        let states = ["ESTAB", "ESTAB", "ESTAB", "SYN-SENT", "CLOSE-WAIT"];
        let ip = ips[(t / 900) % ips.len()];
        let remote_port = remote_ports[(t / 900) % remote_ports.len()];
        let local_port = 49152 + ((t / 900) % 16000) as u16;
        let state = states[(t / 900) % states.len()];
        let up_biased = (t / 900) % 2 == 0;
        let up = if up_biased { 1200.0 + (t % 9000) as f64 } else { 120.0 };
        let down = if up_biased { 160.0 } else { 2200.0 + (t % 9000) as f64 };
        app.conn_list.push(Conn {
            proto: "tcp".to_string(),
            local_addr: String::new(),
            local_port,
            peer: format!("{ip}:{remote_port}"),
            state: state.to_string(),
            listen: false,
            up_bps: up,
            down_bps: down,
            sent: 0,
            recv: 0,
            domain: String::new(),
        });
        if app.conn_list.len() > 8 {
            app.conn_list.remove(0);
        }
        app.conns = app.conn_list.len();
    }

    fn handle_keys(&mut self, ui: &mut Ui) {
        // 搜索框有焦点时一个快捷键都不接。
        // 否则在搜索框里按回车会直接拦掉当前选中的应用——用户只是想确认输入。
        if ui.ctx().egui_wants_keyboard_input() {
            return;
        }
        let (down, up, enter, jump) = ui.input(|i| {
            // jump: (方向, 步长) —— Home/End 一次到顶底，PageUp/PageDown 一屏十几行
            let jump = if i.key_pressed(egui::Key::Home) {
                Some((-1, 9999))
            } else if i.key_pressed(egui::Key::End) {
                Some((1, 9999))
            } else if i.key_pressed(egui::Key::PageUp) {
                Some((-1, 10))
            } else if i.key_pressed(egui::Key::PageDown) {
                Some((1, 10))
            } else {
                None
            };
            (
                i.key_pressed(egui::Key::ArrowDown),
                i.key_pressed(egui::Key::ArrowUp),
                i.key_pressed(egui::Key::Enter),
                jump,
            )
        });
        // 键盘只看「表格实际显示的那份顺序」：过了筛子的行 + 当前排序方式。
        // 以前走的是采集端的累计流量序，点了表头改名序之后 ↓ 会跳到视觉上不相邻的行。
        // 克隆一份是因为同一个函数后面要改 self（提示、选中），借用会打架；
        // 应用数是几十条，每秒一次不值一提。
        let q = self.query.trim().to_lowercase();
        let visible: Vec<AppNet> = visible_apps(
            &self.snap.apps,
            &q,
            self.only_active,
            self.owner,
            self.only_sensitive,
            self.sort_by,
            &self.rate_order,
        )
        .into_iter()
        .cloned()
        .collect();

        if enter {
            // 回车与点开关走同一段逻辑，两处行为不会走偏。
            if let Some(sel) = self.selected.clone() {
                match visible.iter().find(|a| a.key == sel) {
                    Some(app) => self.toggle_block(app),
                    // 选中的行被搜索筛掉了就别动手：眼睛看不见的东西不该被拦。
                    None => {
                        if self.snap.apps.iter().any(|a| a.key == sel) {
                            self.notice =
                                Some(("选中的行已被筛掉，先选中看得见的行".into(), theme::WARN));
                        }
                    }
                }
            }
            return;
        }
        if !down && !up && jump.is_none() {
            return;
        }
        let keys: Vec<String> = visible.iter().map(|a| a.key.clone()).collect();
        if keys.is_empty() {
            return;
        }
        let cur = self
            .selected
            .as_ref()
            .and_then(|s| keys.iter().position(|k| k == s))
            .unwrap_or(0);
        let next = match jump {
            Some((dir, step)) => {
                let target = cur as i64 + dir as i64 * step as i64;
                target.clamp(0, keys.len() as i64 - 1) as usize
            }
            None if down => (cur + 1).min(keys.len() - 1),
            None => cur.saturating_sub(1),
        };
        self.selected = Some(keys[next].clone());
        self.user_picked = true;
        self.detail_open = true;
    }

    fn send(&mut self, cmd: Cmd) {
        let Some(h) = self.helper.as_mut() else {
            self.notice = Some(("服务未连接".into(), theme::DANGER));
            return;
        };
        match h.send(&cmd) {
            Ok(()) => {
                if let Cmd::Block { key } = &cmd {
                    self.notice = Some((format!("已下发阻断：{key}"), theme::WARN));
                }
            }
            Err(e) => self.notice = Some((e, theme::DANGER)),
        }
    }

    fn toggle_block(&mut self, app: &AppNet) {
        // 服务没连上、或服务本身没有权限时改不了 WFP。
        if !self.snap.privileged {
            self.notice = Some((
                "服务未连接或未以 SYSTEM 运行，无法改 WFP（需要管理员授权安装/启动服务）".into(),
                theme::WARN,
            ));
            return;
        }
        let blocked = app.blocked;
        let key = app.key.clone();
        if blocked {
            self.send(Cmd::Unblock { key });
        } else {
            self.send(Cmd::Block { key });
        }
    }

    /// 「关闭进程」的两步确认。详情卡和右键菜单共用，行为不会走偏。
    fn request_kill(&mut self, app: &AppNet) {
        match kill_step(
            self.kill_confirm.as_ref(),
            &app.key,
            std::time::Instant::now(),
        ) {
            KillStep::Fire => {
                self.send(Cmd::Kill {
                    key: app.key.clone(),
                    exe: app.exe.clone(),
                });
                self.kill_confirm = None;
            }
            KillStep::Arm(until) => {
                self.kill_confirm = Some((app.key.clone(), until));
                self.notice = Some(("再点一次确认关闭进程".into(), theme::WARN));
            }
        }
    }

    /// 自绘标题栏：标题 + 官网外链 + 窗口按钮，整条空白处可拖动。
    ///
    /// 关掉了系统装饰才有这一条——只有自绘才能把外链图标放进标题行。
    fn title_bar(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        egui::Panel::top("titlebar")
            .exact_size(42.0)
            .frame(
                Frame::NONE
                    .fill(theme::CHROME)
                    .inner_margin(Margin::symmetric(10, 4))
                    .stroke(Stroke::new(1.0, theme::SEP)),
            )
            .show(ui, |ui| {
                let full = ui.available_rect_before_wrap();
                // 先注册拖动区（底层），再放控件（上层）——反过来的话按钮点不动。
                let drag =
                    ui.interact(full, ui.id().with("titlebar_drag"), Sense::click_and_drag());
                if drag.drag_started() {
                    ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
                }
                if drag.double_clicked() {
                    let max = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
                    ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(!max));
                }

                ui.horizontal_centered(|ui| {
                    // 应用图标：跟 Dock/托盘同一个图，只是这里画在标题行里
                    let tex = self
                        .icon_tex
                        .get_or_insert_with(|| load_app_icon(ui.ctx()))
                        .clone();
                    ui.add(egui::Image::new((tex.id(), egui::vec2(20.0, 20.0))));
                    ui.add_space(8.0);
                    ui.label(
                        RichText::new("天网哨兵")
                            .size(13.0)
                            .strong()
                            .color(theme::TEXT),
                    );
                    // 域名本身就是入口：平时跟副标题同灰度，悬停提亮、光标变手型。
                    // 颜色必须在绘制前定，而悬停结果绘制后才有——所以用上一帧的
                    // 悬停状态决定这一帧的颜色，差一帧肉眼看不出来。
                    let hot = self.link_hot;
                    let text = RichText::new("· Skynet.Club").size(11.0).color(if hot {
                        theme::TEXT
                    } else {
                        theme::FAINT
                    });
                    let resp = ui
                        .add(egui::Label::new(text).sense(Sense::click()))
                        .on_hover_text("打开 skynet.club");
                    if resp.hovered() {
                        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                    }
                    if resp.hovered() != self.link_hot {
                        self.link_hot = resp.hovered();
                        ui.ctx().request_repaint();
                    }
                    if resp.clicked() {
                        crate::platform::open_url("https://skynet.club");
                    }

                    ui.add_space(16.0);
                    if navtab(ui, "网络", self.view == ViewKind::Network, None) {
                        self.view = ViewKind::Network;
                    }
                    ui.add_space(6.0);
                    let badge = if self.snap.consent.is_some() { Some("1") } else { None };
                    if navtab(ui, "上传授权", self.view == ViewKind::Privacy, badge) {
                        self.view = ViewKind::Privacy;
                    }

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if win_button(ui, WinBtn::Close) {
                            // 交给 close_action 决定：有托盘就收起（服务连接不动），
                            // 没托盘才真的退出并断开会话。
                            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                        }
                        if win_button(ui, WinBtn::Max) {
                            let max = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
                            ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(!max));
                        }
                        if win_button(ui, WinBtn::Min) {
                            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
                        }
                        // 最小化的左边：哨兵模式按钮（方块+圆点图标 + 文字，对齐 Demo 的 .sentinel-btn）
                        if sentinel_button(ui) {
                            self.enter_mini(&ctx);
                        }
                    });
                });
            });
    }

    fn consent_modal(&mut self, ctx: &egui::Context) {
        let Some(p) = self.snap.consent.clone() else {
            self.last_prompt_id = None;
            return;
        };
        if self.last_prompt_id != Some(p.id) {
            self.last_prompt_id = Some(p.id);
        }
        let tex = self
            .icon_tex
            .get_or_insert_with(|| load_app_icon(ctx))
            .clone();
        let mut cmd: Option<Cmd> = None;
        let screen = ctx.content_rect();
        let width = 540.0;
        let modal_pos = pos2(
            (screen.center().x - width / 2.0).max(8.0),
            (screen.center().y - 175.0).max(8.0),
        );
        // 遮罩暗层（Demo 的 .overlay：rgba(7,9,7,.62)）
        egui::Area::new(egui::Id::new("consent_overlay"))
            .order(egui::Order::Middle)
            .fixed_pos(screen.min)
            .show(ctx, |ui| {
                ui.painter().rect_filled(
                    screen,
                    0.0,
                    Color32::from_rgba_unmultiplied(7, 9, 7, 158),
                );
            });
        egui::Area::new(egui::Id::new("consent_modal"))
            .order(egui::Order::Foreground)
            .fixed_pos(modal_pos)
            .show(ctx, |ui| {
                Frame::NONE
                    .fill(Color32::from_rgb(0x30, 0x34, 0x30))
                    .stroke(Stroke::new(1.0, theme::WARN.gamma_multiply(0.75)))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(Margin::same(20))
                    .show(ui, |ui| {
                        ui.set_width(width - 40.0);
                        ui.horizontal(|ui| {
                            ui.add(egui::Image::new((tex.id(), vec2(22.0, 22.0))));
                            ui.add_space(6.0);
                            ui.label(
                                RichText::new("是否允许该应用上传数据？")
                                    .size(15.0)
                                    .strong()
                                    .color(theme::TEXT),
                            );
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                Frame::NONE
                                    .fill(theme::DANGER.gamma_multiply(0.14))
                                    .stroke(Stroke::new(
                                        1.0,
                                        theme::DANGER.gamma_multiply(0.45),
                                    ))
                                    .corner_radius(CornerRadius::same(10))
                                    .inner_margin(Margin::symmetric(8, 3))
                                    .show(ui, |ui| {
                                        ui.label(
                                            RichText::new("● 已阻断")
                                                .size(10.5)
                                                .color(theme::DANGER),
                                        );
                                    });
                            });
                        });
                        ui.add_space(14.0);
                        let app_name = if p.app_name.is_empty() {
                            "未知应用"
                        } else {
                            p.app_name.as_str()
                        };
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            ui.label(
                                RichText::new(app_name)
                                    .size(13.0)
                                    .strong()
                                    .color(theme::TEXT),
                            );
                            if !p.publisher.is_empty() {
                                Frame::NONE
                                    .fill(theme::DOCK)
                                    .stroke(Stroke::new(1.0, theme::SEP))
                                    .corner_radius(CornerRadius::same(3))
                                    .inner_margin(Margin::symmetric(6, 2))
                                    .show(ui, |ui| {
                                        ui.label(
                                            RichText::new(format!("发布者 {}", p.publisher))
                                                .size(10.5)
                                                .color(theme::DIM),
                                        );
                                    });
                            }
                        });
                        ui.add_space(4.0);
                        let mut detail = String::new();
                        if !p.exe.is_empty() {
                            detail.push_str(&p.exe);
                        }
                        if let Some(pid) = p.pids.first() {
                            if !detail.is_empty() {
                                detail.push_str(" · ");
                            }
                            detail.push_str(&format!("PID {pid}"));
                        }
                        if !p.user.is_empty() {
                            if !detail.is_empty() {
                                detail.push_str(" · ");
                            }
                            detail.push_str(&p.user);
                        }
                        if !detail.is_empty() {
                            ui.add(
                                egui::Label::new(
                                    RichText::new(detail)
                                        .size(10.5)
                                        .monospace()
                                        .color(theme::FAINT),
                                )
                                .truncate(),
                            );
                        }
                        ui.add_space(2.0);
                        ui.horizontal(|ui| {
                            ui.label(RichText::new("远端").size(11.0).color(theme::FAINT));
                            ui.add(
                                egui::Label::new(
                                    RichText::new(&p.remote)
                                        .size(11.0)
                                        .monospace()
                                        .color(theme::TEXT),
                                )
                                .wrap(),
                            );
                        });
                        ui.add_space(10.0);
                        let (sep_rect, _) = ui.allocate_exact_size(
                            vec2(ui.available_width(), 1.0),
                            Sense::hover(),
                        );
                        ui.painter().rect_filled(sep_rect, 0.0, theme::SEP);
                        ui.add_space(10.0);
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
                            for (label, value) in [
                                ("后台上传", human_bytes(p.bytes_up)),
                                ("下行", human_bytes(p.bytes_down)),
                                ("长连接", format!("{} 秒", p.duration_secs)),
                            ] {
                                Frame::NONE
                                    .fill(theme::ROW_ALT)
                                    .stroke(Stroke::new(1.0, theme::SEP))
                                    .corner_radius(CornerRadius::same(4))
                                    .inner_margin(Margin::symmetric(8, 4))
                                    .show(ui, |ui| {
                                        ui.label(
                                            RichText::new(format!("{label} {value}"))
                                                .size(11.0)
                                                .color(theme::TEXT),
                                        );
                                    });
                            }
                        });
                        ui.add_space(10.0);
                        Frame::NONE
                            .fill(theme::WARN.gamma_multiply(0.12))
                            .stroke(Stroke::new(1.0, theme::WARN.gamma_multiply(0.45)))
                            .corner_radius(CornerRadius::same(5))
                            .inner_margin(Margin::symmetric(10, 8))
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.horizontal_wrapped(|ui| {
                                    Frame::NONE
                                        .fill(theme::WARN)
                                        .corner_radius(CornerRadius::same(3))
                                        .inner_margin(Margin::symmetric(5, 1))
                                        .show(ui, |ui| {
                                            ui.label(
                                                RichText::new("判定")
                                                    .size(10.0)
                                                    .strong()
                                                    .color(theme::BG),
                                            );
                                        });
                                    ui.add_space(4.0);
                                    let reason = if p.reason.is_empty() {
                                        "该应用正在后台上传数据"
                                    } else {
                                        p.reason.as_str()
                                    };
                                    ui.label(
                                        RichText::new(reason).size(12.0).strong().color(
                                            Color32::from_rgb(0xff, 0xd5, 0x8a),
                                        ),
                                    );
                                });
                            });
                        ui.add_space(6.0);
                        ui.label(
                            RichText::new("仅基于行为元数据，未检查加密内容")
                                .size(10.5)
                                .color(theme::FAINT),
                        );
                        ui.add_space(14.0);
                        let total_w = ui.available_width();
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 10.0;
                            let deny_w = (total_w * 0.57).max(180.0);
                            let allow_w = (total_w - deny_w - 10.0).max(120.0);
                            if ui
                                .add(
                                    Button::new(
                                        RichText::new("否 / 拦截（默认）")
                                            .size(12.0)
                                            .strong()
                                            .color(Color32::from_rgb(0xff, 0xd0, 0xd0)),
                                    )
                                    .fill(Color32::from_rgb(0x47, 0x34, 0x34))
                                    .min_size(vec2(deny_w, 34.0)),
                                )
                                .clicked()
                            {
                                cmd = Some(Cmd::ConsentDecision {
                                    id: p.id,
                                    allow: false,
                                });
                            }
                            if ui
                                .add(
                                    Button::new(
                                        RichText::new("是 / 允许").size(12.0).color(theme::TEXT),
                                    )
                                    .fill(theme::FIELD)
                                    .min_size(vec2(allow_w, 34.0)),
                                )
                                .clicked()
                            {
                                cmd = Some(Cmd::ConsentDecision {
                                    id: p.id,
                                    allow: true,
                                });
                            }
                        });
                    });
            });
        if let Some(c) = cmd {
            self.send(c);
        }
    }

    fn privacy_view(&mut self, ui: &mut Ui) {
        let rules = self.snap.privacy_rules.clone();
        let pending = self.snap.consent.is_some();
        let mut cmd: Option<Cmd> = None;
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                Frame::NONE
                    .fill(theme::BG)
                    .inner_margin(Margin::symmetric(16, 12))
                    .show(ui, |ui| {
                        ui.label(RichText::new("上传授权").size(16.0).strong().color(theme::TEXT));
                        ui.label(
                            RichText::new("默认保护：可疑后台上传先拦截，再由你决定是否允许")
                                .size(11.0)
                                .color(theme::FAINT),
                        );
                        ui.add_space(12.0);
                        Frame::NONE
                            .fill(theme::ROW_ALT)
                            .stroke(Stroke::new(1.0, theme::SEP))
                            .corner_radius(CornerRadius::same(6))
                            .inner_margin(Margin::same(12))
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.horizontal(|ui| {
                                    ui.label(
                                        RichText::new(if pending { "待处理请求 · 1" } else { "待处理请求 · 0" })
                                            .size(12.0)
                                            .strong()
                                            .color(theme::TEXT),
                                    );
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        ui.label(
                                            RichText::new(if pending { "有上传请求等待决定" } else { "当前没有待处理请求" })
                                                .size(11.0)
                                                .color(if pending { theme::WARN } else { theme::FAINT }),
                                        );
                                    });
                                });
                            });
                        ui.add_space(12.0);
                        Frame::NONE
                            .fill(theme::ROW_ALT)
                            .stroke(Stroke::new(1.0, theme::SEP))
                            .corner_radius(CornerRadius::same(6))
                            .inner_margin(Margin::same(12))
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.label(
                                    RichText::new(format!("授权规则 · {}", rules.len()))
                                        .size(12.0)
                                        .strong()
                                        .color(theme::TEXT),
                                );
                                ui.label(
                                    RichText::new("所有“允许 / 拦截”决定都从这里管理；撤销后下一次上传会重新询问。")
                                        .size(10.5)
                                        .color(theme::FAINT),
                                );
                                ui.add_space(6.0);
                                if rules.is_empty() {
                                    ui.label(RichText::new("还没有授权规则。").size(11.0).color(theme::FAINT));
                                }
                                for r in &rules {
                                    ui.separator();
                                    ui.horizontal(|ui| {
                                        ui.label(RichText::new(&r.app).size(12.0).color(theme::TEXT));
                                        ui.label(
                                            RichText::new(if r.allow { "允许" } else { "拦截" })
                                                .size(10.5)
                                                .color(if r.allow { theme::OK } else { theme::DANGER }),
                                        );
                                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                            if ui.add(Button::new(RichText::new("撤销").size(11.0).color(theme::DANGER)).fill(theme::FIELD)).clicked() {
                                                cmd = Some(Cmd::PrivacySet { app: r.app.clone(), allow: None });
                                            }
                                            let flip = if r.allow { "改为拦截" } else { "改为允许" };
                                            if ui.add(Button::new(RichText::new(flip).size(11.0).color(theme::TEXT)).fill(theme::FIELD)).clicked() {
                                                cmd = Some(Cmd::PrivacySet { app: r.app.clone(), allow: Some(!r.allow) });
                                            }
                                        });
                                    });
                                }
                            });
                    });
            });
        if let Some(c) = cmd {
            self.send(c);
        }
    }

    fn sensors_view(&mut self, ui: &mut Ui) {
        let snap = &self.snap;
        let now = crate::model::now_unix();
        let active_total = snap.sensors.iter().filter(|s| s.active).count();
        egui::CentralPanel::no_frame()
            .frame(
                Frame::NONE
                    .fill(theme::BG)
                    .inner_margin(Margin::symmetric(14, 10)),
            )
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("传感器活动").size(15.0).color(theme::TEXT));
                    ui.add_space(8.0);
                    let (txt, color) = if active_total > 0 {
                        (format!("{active_total} 个正在使用"), theme::WARN)
                    } else if snap.sensors.is_empty() {
                        ("未检测到使用记录".to_string(), theme::FAINT)
                    } else {
                        ("当前没有应用在用".to_string(), theme::OK)
                    };
                    ui.label(RichText::new(txt).size(11.0).color(color));
                });
                ui.add_space(2.0);
                ui.label(
                    RichText::new(
                        "数据源：CapabilityAccessManager ConsentStore（只记录最近一次使用）",
                    )
                    .size(10.0)
                    .color(theme::FAINT),
                );
                ui.add_space(4.0);
                ui.separator();
                ui.add_space(6.0);
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        sensor_card(ui, crate::model::SensorKind::Camera, snap, now);
                        ui.add_space(8.0);
                        sensor_card(ui, crate::model::SensorKind::Microphone, snap, now);
                        ui.add_space(8.0);
                        sensor_card(ui, crate::model::SensorKind::Location, snap, now);
                        ui.add_space(8.0);
                        accelerometer_card(ui, snap);
                        ui.add_space(8.0);
                        sensor_history_card(ui, snap, now);
                    });
            });
    }

    fn top_bar(&mut self, ui: &mut Ui) {
        egui::Panel::top("bar")
            .exact_size(54.0)
            .frame(
                Frame::NONE
                    .fill(theme::DOCK)
                    .inner_margin(Margin::symmetric(14, 8))
                    .stroke(Stroke::new(1.0, theme::SEP)),
            )
            .show(ui, |ui| {
                // 敏感端口是真实监听数据，但只作为筛选条件，不再当成一个孤立的红色提示。
                // 计数口径：在当前搜索/「有流量」/「他人」过滤之后，数「应用行」，
                // 不数端口——一个 System 进程同时监听 139 + 445，只会在列表里出现一行。
                let q_now = self.query.trim().to_lowercase();
                let mut risky: Vec<(u16, &'static str)> = Vec::new();
                let mut sensitive_apps = 0usize;
                for a in &self.snap.apps {
                    if !matches_filter(a, &q_now, self.only_active, self.owner) {
                        continue;
                    }
                    let mut hit = false;
                    for p in &a.listen_ports {
                        if let Some(label) = crate::risk::high_risk_label(*p) {
                            risky.push((*p, label));
                            hit = true;
                        }
                    }
                    if hit {
                        sensitive_apps += 1;
                    }
                }
                risky.sort_by_key(|(p, _)| *p);
                risky.dedup_by_key(|(p, _)| *p);
                // 没有敏感应用时，筛选条件自动失效，避免列表被一个看不见的开关清空。
                if sensitive_apps == 0 {
                    self.only_sensitive = false;
                }
                let risky_hint = if sensitive_apps == 0 {
                    String::new()
                } else {
                    let ports: Vec<u16> = risky.iter().map(|(p, _)| *p).collect();
                    format!(
                        "本机 {} 个应用正在监听 {} 个服务端口（不代表外网可达，入站是否放行取决于防火墙）：\n{}",
                        sensitive_apps,
                        risky.len(),
                        crate::risk::describe_grouped(&ports)
                    )
                };

                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(format!("{} 个应用联网", self.snap.apps.len()))
                            .size(13.0)
                            .strong()
                            .color(theme::TEXT),
                    );

                    ui.add_space(12.0);
                    ui.add(
                        egui::TextEdit::singleline(&mut self.query)
                            .hint_text("搜应用 / 厂商 / 用户")
                            .desired_width(190.0)
                            .font(egui::TextStyle::Body),
                    );
                    // 账户筛选是单选：全部 / 系统 / 用户 / 应用（Demo 的 .seg 分段控件）
                    const OWNERS: [(&str, OwnerFilter); 4] = [
                        ("全部", OwnerFilter::All),
                        ("系统", OwnerFilter::System),
                        ("用户", OwnerFilter::User),
                        ("应用", OwnerFilter::App),
                    ];
                    let opts: Vec<(&str, bool)> = OWNERS
                        .iter()
                        .map(|(l, v)| (*l, self.owner == *v))
                        .collect();
                    if let Some(i) = seg_group(ui, &opts) {
                        self.owner = OWNERS[i].1;
                    }

                    // 独立开关：有流量、只看敏感应用
                    ui.add_space(8.0);
                    filter_chip(ui, "有流量", &mut self.only_active);
                    if sensitive_apps > 0 {
                        let label = format!("服务端口 {}", sensitive_apps);
                        filter_chip_hint(ui, &label, &mut self.only_sensitive, Some(&risky_hint));
                    }

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        // 统计用「规则数」而不是「当前生效数」：
                        // 应用没开着时规则还在，数字不该跟着跳。
                        if self.snap.rule_count > 0 {
                            ui.label(
                                RichText::new(format!("已拦截 {} ", self.snap.rule_count))
                                    .size(11.0)
                                    .color(theme::WARN),
                            )
                            .on_hover_text(
                                "规则存在磁盘上，关掉界面或重启后仍然生效。\n\
                                 WFP 不提供按过滤器的拦截计数。",
                            );
                        }

                        // 演示模式（有数据但没连服务）不显示「重连服务」——那不是断连。
                        if self.helper.is_none() && !self.snap.privileged {
                            if ui
                                .add(
                                    Button::new(RichText::new("重连服务").size(11.5))
                                        .min_size(vec2(88.0, 24.0)),
                                )
                                .clicked()
                            {
                                self.reconnect_now();
                            }
                        } else if !self.snap.privileged {
                            // 连上了但服务没权限：重连没用，直接说清楚。
                            ui.label(
                                RichText::new("服务权限不足")
                                    .size(11.0)
                                    .color(theme::DANGER),
                            )
                            .on_hover_text(
                                "服务已连接，但没有权限改 WFP。\n\
                                 请以管理员运行 scripts\\install.ps1 安装/启动 LocalSystem 服务。",
                            );
                        }
                    });
                });
            });
    }

    /// 手动重连服务，不等退避计时。GUI 本身永远不提权。
    fn reconnect_now(&mut self) {
        match Helper::connect() {
            Ok(h) => {
                self.helper = Some(h);
                self.reconnect_at = None;
                self.reconnect_tries = 0;
                self.notice = Some(("服务已连接".into(), theme::OK));
            }
            Err(e) => {
                self.notice = Some((format!("服务未运行：{e}"), theme::DANGER));
            }
        }
    }

    fn bottom_bar(&mut self, ui: &mut Ui) {
        egui::Panel::bottom("status")
            .exact_size(28.0)
            // 右边距取 12：和右侧详情卡的 inner_margin(12) 一致，
            // 底栏最右边的方向控件才会和上面 terminal 窗体的右边框落在同一条竖线上。
            .frame(Frame::NONE.fill(theme::BG).inner_margin(Margin {
                left: 14,
                right: 12,
                top: 4,
                bottom: 4,
            }))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    // 左：● 服务已连接（SYSTEM）· 状态（对齐 Demo 的 .status-left）
                    let (dot, dot_color) = if self.helper.is_some() {
                        ("● 服务已连接（SYSTEM）", theme::OK)
                    } else {
                        ("○ 服务未连接", theme::DANGER)
                    };
                    ui.label(RichText::new(dot).size(11.0).color(dot_color));
                    ui.label(RichText::new("·").size(11.0).color(theme::FAINT));

                    // 状态消息：notice 优先（带各自的语义色），默认状态用 Demo 的 --green。
                    let (msg, color) = if let Some((m, c)) = &self.notice {
                        (m.clone(), *c)
                    } else if let Some(e) = &self.snap.error {
                        (format!("采集异常：{e}"), theme::DANGER)
                    } else {
                        (self.status.clone(), theme::GREEN)
                    };
                    ui.add(
                        egui::Label::new(RichText::new(&msg).size(11.0).color(color)).truncate(),
                    );

                    // 右：固定说明
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(
                            RichText::new("天网哨兵 · 观测与按应用拦截")
                                .size(11.0)
                                .color(theme::FAINT),
                        );
                    });
                });
            });
    }

    /// 表头上方的全机流量总览。高度 116、宽度与列表同宽（对齐 Demo 的 .traffic-card）——
    /// 一眼看到「整机现在多忙、什么时候起过峰」，再往下看是哪个应用干的。
    fn traffic_panel(&mut self, ui: &mut Ui) {
        let width = ui.available_width();
        let (rect, _) = ui.allocate_exact_size(vec2(width, 116.0), Sense::hover());
        let p = ui.painter().clone();

        // 底色 + 底边（Demo：background #1b1e1b；border-bottom #343a34）
        p.rect_filled(rect, 0.0, Color32::from_rgb(0x1b, 0x1e, 0x1b));
        p.rect_stroke(
            rect,
            0.0,
            Stroke::new(1.0, Color32::from_rgb(0x34, 0x3a, 0x34)),
            StrokeKind::Inside,
        );

        // 网格 + 波形铺满整卡，标题叠在上面（Demo 的 SVG 也铺满整卡）。
        traffic_chart(&p, rect, &self.total.up, &self.total.down);

        let cur_up = self.total.up.last().copied().unwrap_or(0.0);
        let cur_down = self.total.down.last().copied().unwrap_or(0.0);
        let up = human_rate(cur_up);
        let down = human_rate(cur_down);

        p.text(
            pos2(rect.left() + 14.0, rect.top() + 8.0),
            Align2::LEFT_TOP,
            "全机流量 · 近 1 分钟",
            FontId::proportional(12.0),
            theme::TEXT,
        );
        let rate_y = rect.top() + 15.0;
        let up_text = format!("↑ {} {}", up.0, up.1);
        p.text(
            pos2(rect.left() + 146.0, rate_y),
            Align2::LEFT_CENTER,
            &up_text,
            FontId::monospace(11.5),
            Color32::from_rgb(0xff, 0x9a, 0x8a),
        );
        let up_w = up_text.chars().count() as f32 * 7.0;
        let down_text = format!("↓ {} {}", down.0, down.1);
        p.text(
            pos2(rect.left() + 146.0 + up_w + 14.0, rate_y),
            Align2::LEFT_CENTER,
            &down_text,
            FontId::monospace(11.5),
            Color32::from_rgb(0x7f, 0xd9, 0x9a),
        );

        if self.total.up.len() < 10 {
            p.text(
                pos2(rect.left() + 14.0, rect.top() + 40.0),
                Align2::LEFT_TOP,
                "采集中…",
                FontId::proportional(10.0),
                theme::SEP,
            );
        }
    }

    fn table(&mut self, ui: &mut Ui) {
        ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
        let cols = layout_cols(ui.available_width());
        self.traffic_panel(ui);
        ui.add_space(6.0);
        if let Some(next) = header_row(ui, cols, self.sort_by) {
            self.sort_by = next;
            // 点「带宽」时把这一刻的数值冻下来：数字仍每秒刷新，行序不再跟着变。
            // 否则排序键是瞬时的，每秒重排一次，用户点按钮那一行已经移位了。
            self.rate_order = if next == SortBy::Rate {
                self.snap
                    .apps
                    .iter()
                    .map(|a| (a.key.clone(), a.bps()))
                    .collect()
            } else {
                HashMap::new()
            };
        }

        let mut clicked_row: Option<String> = None;
        // 右键菜单只置标志，动作在循环外做，避免借 self 的 UI 闭包里再借一次。
        let mut ctx_block: Option<String> = None;
        let mut ctx_kill: Option<String> = None;
        let mut ctx_priv: Option<(String, u8)> = None;

        // 三个筛子：搜索词（名字/厂商/用户）、有流量、只看他人。
        // 过滤只影响显示，不影响采集与拦截状态。
        let q = self.query.trim().to_lowercase();
        let visible = visible_apps(
            &self.snap.apps,
            &q,
            self.only_active,
            self.owner,
            self.only_sensitive,
            self.sort_by,
            &self.rate_order,
        );

        // 真实进程图标：只为还没见过的 exe 提取一次，之后走缓存。
        // 提取放在滚动区外面，行渲染只读缓存，避免在行循环里借 self 改缓存。
        {
            let ctx = ui.ctx().clone();
            for a in &visible {
                if a.exe.is_empty() || self.app_icons.contains_key(&a.exe) {
                    continue;
                }
                let tex = extract_exe_icon(&a.exe)
                    .map(|img| ctx.load_texture(&a.exe, img, egui::TextureOptions::LINEAR));
                self.app_icons.insert(a.exe.clone(), tex);
            }
        }

        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                if visible.is_empty() {
                    ui.add_space(28.0);
                    ui.vertical_centered(|ui| {
                        let msg = if !self.snap.apps.is_empty() {
                            "没有匹配的应用（清掉筛选试试）"
                        } else if self.snap.privileged {
                            "当前没有联网进程"
                        } else {
                            "服务未连接：请确认天网哨兵服务已安装并启动"
                        };
                        ui.label(RichText::new(msg).size(12.0).color(theme::FAINT));
                    });
                    return;
                }

                for (idx, app) in visible.iter().enumerate() {
                    let sel = self.selected.as_deref() == Some(app.key.as_str());
                    let (rect, _) =
                        ui.allocate_exact_size(vec2(ui.available_width(), ROW_H), Sense::hover());

                    // 行底色对齐 Demo：默认透明露底，选中 / 阻断（含叠加）才有底色。
                    let bg = if sel && app.blocked {
                        Some(Color32::from_rgb(0x44, 0x30, 0x30))
                    } else if sel {
                        Some(theme::ROW_SEL)
                    } else if app.blocked {
                        Some(Color32::from_rgb(0x3a, 0x29, 0x29))
                    } else {
                        None
                    };
                    if let Some(bg) = bg {
                        ui.painter().rect_filled(rect, 0.0, bg);
                    }
                    // 底边线：Demo 的 .trow 每行都有 border-bottom #303430。
                    ui.painter().line_segment(
                        [pos2(rect.left(), rect.bottom()), pos2(rect.right(), rect.bottom())],
                        Stroke::new(1.0, Color32::from_rgb(0x30, 0x34, 0x30)),
                    );
                    if sel {
                        // 选中行左缘 2px 内阴影（Demo：inset 2px 0 0 var(--green)）。
                        ui.painter().rect_filled(
                            Rect::from_min_size(rect.min, vec2(2.0, rect.height())),
                            0.0,
                            theme::GREEN,
                        );
                    }

                    // 整行可点：列表只负责选，操控在右侧详情卡里
                    let row_resp = ui.interact(rect, ui.id().with(("row", idx)), Sense::click());
                    if row_resp.hovered() && !sel {
                        ui.painter().rect_filled(rect, 0.0, theme::ROW_HOVER);
                    }
                    let was_clicked = row_resp.clicked();
                    // 行是自绘的；补一个可选中的语义，键盘/读屏才知道这是一行应用。
                    row_resp.widget_info(|| {
                        egui::WidgetInfo::selected(
                            egui::WidgetType::SelectableLabel,
                            true,
                            sel,
                            format!("{} · {} · {}", app.name, app.vendor, app.user),
                        )
                    });
                    // 右键：与详情卡同一套动作和视觉（图标 + 中文 + 竖线分组）。
                    let confirming = self
                        .kill_confirm
                        .as_ref()
                        .map(|(k, t)| k == &app.key && *t > std::time::Instant::now())
                        .unwrap_or(false);
                    row_resp.context_menu(|ui| {
                        ui.set_min_width(150.0);
                        ui.spacing_mut().item_spacing.y = 6.0;
                        let (label, icon, fg, hint) = if app.blocked {
                            (
                                "解除拦截",
                                ActionIcon::Check,
                                theme::DIM,
                                "解除拦截，恢复这个应用的网络",
                            )
                        } else {
                            (
                                "拦截",
                                ActionIcon::Ban,
                                theme::DANGER,
                                "断掉这个应用的全部网络（出站+入站，可解除）",
                            )
                        };
                        if action_button(ui, icon, label, fg, hint) {
                            ctx_block = Some(app.key.clone());
                            ui.close();
                        }
                        // 上下两项之间用一条横向分割线分组。
                        ui.separator();
                        let (ktext, kfg) = if confirming {
                            ("确认关闭", theme::DANGER)
                        } else {
                            ("关闭进程", theme::WARN)
                        };
                        if action_button(
                            ui,
                            ActionIcon::Power,
                            ktext,
                            kfg,
                            "强制结束该应用的进程（不可撤销）",
                        ) {
                            ctx_kill = Some(app.key.clone());
                            ui.close();
                        }
                        ui.separator();
                        let pu = self.priv_ui.get(&app.key).copied().unwrap_or_default();
                        let (ul, uf) = if pu.upload_allowed {
                            ("禁止上传", theme::WARN)
                        } else {
                            ("允许上传", theme::DIM)
                        };
                        if action_button(ui, ActionIcon::Ban, ul, uf, "切换上传权限") {
                            ctx_priv = Some((app.key.clone(), 0));
                            ui.close();
                        }
                        if pu.upload_allowed {
                            let (ll, lf) = if pu.upload_limit.is_some() {
                                ("取消上行限速", theme::DIM)
                            } else {
                                ("上行限速 10 KB/s", theme::DIM)
                            };
                            if action_button(ui, ActionIcon::Check, ll, lf, "切换上行限速") {
                                ctx_priv = Some((app.key.clone(), 1));
                                ui.close();
                            }
                        }
                        let (cl, cf) = if pu.long_conn {
                            ("禁止长连接", theme::WARN)
                        } else {
                            ("允许长连接", theme::DIM)
                        };
                        if action_button(ui, ActionIcon::Ban, cl, cf, "切换后台长连接") {
                            ctx_priv = Some((app.key.clone(), 2));
                            ui.close();
                        }
                    });

                    // 列表行不弹 tooltip：右侧详情卡已经承担完整信息，
                    // 悬停弹窗会挡住相邻行、打断扫视。
                    if was_clicked {
                        clicked_row = Some(app.key.clone());
                    }

                    let base = rect.left();
                    let y = rect.center().y;

                    // 类型徽标独占第一列（38px），对齐 Demo 的 kind-badge 列。
                    kind_badge(ui, app.kind, base + cols.kind_x, y);

                    // 名字列：图标 + 名字 + 右侧的状态徽标（↑/链/麦摄位加）。
                    let name_left = base + cols.name_x;
                    let mut name_x = name_left;
                    // 他人进程：名字列最左加一个小圆点，图标随之右移。
                    if !app.mine {
                        ui.painter()
                            .circle_filled(pos2(name_x + 2.0, y), 2.6, theme::WARN);
                        name_x += 10.0;
                    }
                    name_x += app_icon(
                        ui,
                        self.app_icons.get(&app.exe).and_then(|t| t.as_ref()),
                        &app.name,
                        name_x,
                        y,
                    ) + 4.0;
                    // 监听敏感端口的应用名字用警示色，扫一眼就能挑出来。
                    let has_risk = app
                        .listen_ports
                        .iter()
                        .any(|p| crate::risk::high_risk_label(*p).is_some());
                    let name_color = if app.blocked {
                        theme::FAINT
                    } else if has_risk {
                        theme::DANGER
                    } else {
                        theme::TEXT
                    };
                    let name_text_w = (name_left + cols.name_w - name_x - 6.0).max(0.0);
                    cell_text(ui, name_x, y, name_text_w, &app.name, name_color, false, 12.0);
                    if !app.blocked {
                        // 收集所有行内状态徽标，从右往左画，多个之间用深灰「|」分隔。
                        let mut badges: Vec<(RowGlyph, Color32)> = Vec::new();
                        let pu = self.priv_ui.get(&app.key).copied().unwrap_or_default();
                        if !pu.upload_allowed {
                            badges.push((RowGlyph::Upload, theme::WARN));
                        } else if pu.upload_limit.is_some() {
                            badges.push((RowGlyph::Upload, Color32::from_rgb(0x7f, 0xb8, 0xc9)));
                        }
                        if app.conns > 1 {
                            badges.push((RowGlyph::Link, Color32::from_rgb(0xd9, 0xb8, 0xf0)));
                        }
                        for s in &self.snap.sensors {
                            if s.app_name == app.name {
                                let (glyph, c) = match s.kind {
                                    crate::model::SensorKind::Microphone => {
                                        (RowGlyph::Mic, Color32::from_rgb(0xe0, 0xa9, 0x4a))
                                    }
                                    crate::model::SensorKind::Camera => {
                                        (RowGlyph::Camera, Color32::from_rgb(0xe4, 0x8b, 0x8b))
                                    }
                                    crate::model::SensorKind::Location => {
                                        (RowGlyph::Location, Color32::from_rgb(0x7f, 0xb2, 0xe5))
                                    }
                                    crate::model::SensorKind::Accelerometer => {
                                        (RowGlyph::Accel, Color32::from_rgb(0x9f, 0xd6, 0xa9))
                                    }
                                };
                                badges.push((glyph, c));
                            }
                        }
                        let mut ix = name_left + cols.name_w - 6.0;
                        let icon = 20.0;
                        let n = badges.len();
                        for (i, (glyph, c)) in badges.iter().enumerate() {
                            let r = Rect::from_center_size(pos2(ix - icon / 2.0, y), vec2(icon, icon));
                            paint_row_glyph(ui.painter(), r, *glyph, *c);
                            ix -= icon;
                            if i < n - 1 {
                                // 深灰竖分隔线
                                ix -= 4.0;
                                ui.painter().line_segment(
                                    [pos2(ix + 1.0, y - 6.0), pos2(ix + 1.0, y + 6.0)],
                                    Stroke::new(1.0, theme::SEP),
                                );
                                ix -= 6.0;
                            }
                        }
                    }

                    cell_text(
                        ui,
                        base + cols.vendor_x,
                        y,
                        cols.vendor_w - 8.0,
                        if app.vendor == "未知" {
                            "—"
                        } else {
                            &app.vendor
                        },
                        theme::DIM,
                        false,
                        11.5,
                    );

                    // 表格里只显示账户名，域名在详情卡里给全；
                    // 否则每行都是同一个被截断的 "SKYNET-CLUB.."，纯噪音。
                    cell_text(
                        ui,
                        base + cols.user_x,
                        y,
                        cols.user_w - 8.0,
                        short_user(&app.user),
                        if app.mine { theme::DIM } else { theme::WARN },
                        false,
                        11.5,
                    );

                    // 端口 / 上行 / 下行 / 带宽：右对齐等宽，与 Demo 的 .cell-num 一致。
                    let ports = ports_text(app);
                    cell_num(ui, base + cols.port_x, y, cols.port_w - 6.0, &ports, theme::DIM);
                    let (up_v, up_u) = human_rate(app.up_bps);
                    let (dn_v, dn_u) = human_rate(app.down_bps);
                    let (bw_v, bw_u) = human_rate(app.bps());
                    cell_num(
                        ui,
                        base + cols.up_x,
                        y,
                        cols.up_w - 6.0,
                        &format!("{up_v} {up_u}"),
                        theme::DIM,
                    );
                    cell_num(
                        ui,
                        base + cols.down_x,
                        y,
                        cols.down_w - 6.0,
                        &format!("{dn_v} {dn_u}"),
                        theme::DIM,
                    );
                    cell_num(
                        ui,
                        base + cols.bw_x,
                        y,
                        cols.bw_w - 6.0,
                        &format!("{bw_v} {bw_u}"),
                        theme::TEXT,
                    );

                    let wave_rect = Rect::from_min_size(
                        pos2(base + cols.wave_x + 2.0, rect.top() + 5.0),
                        vec2(cols.wave_w - 8.0, ROW_H - 10.0),
                    );
                    match self.waves.get(&app.key) {
                        Some(w) if w.up.len() > 2 => {
                            sparkline(ui, wave_rect, &w.up, &w.down, app.blocked)
                        }
                        _ => {
                            ui.painter().text(
                                pos2(wave_rect.left(), wave_rect.center().y),
                                Align2::LEFT_CENTER,
                                "采样中…",
                                FontId::proportional(10.0),
                                theme::SEP,
                            );
                        }
                    }

                    // 被阻断的行在波形右侧给一个极小的红点，滚动时也能扫到
                    if app.blocked {
                        ui.painter().circle_filled(
                            pos2(rect.right() - 12.0, rect.center().y),
                            3.0,
                            theme::DANGER,
                        );
                    }
                }
            });

        if let Some(key) = ctx_block {
            if let Some(app) = self.snap.apps.iter().find(|a| a.key == key).cloned() {
                self.selected = Some(key);
                self.user_picked = true;
                self.detail_open = true;
                self.toggle_block(&app);
            }
        }
        if let Some((key, kind)) = ctx_priv {
            let e = self.priv_ui.entry(key).or_default();
            match kind {
                0 => e.upload_allowed = !e.upload_allowed,
                1 => e.upload_limit = if e.upload_limit.is_some() { None } else { Some(10) },
                _ => e.long_conn = !e.long_conn,
            }
        }
        if let Some(key) = ctx_kill {
            if let Some(app) = self.snap.apps.iter().find(|a| a.key == key).cloned() {
                self.selected = Some(key);
                self.user_picked = true;
                self.detail_open = true;
                self.request_kill(&app);
            }
        }
        if let Some(key) = clicked_row {
            self.selected = Some(key);
            self.user_picked = true;
            self.detail_open = true;
        }
    }

    fn detail(&mut self, ui: &mut Ui) {
        if !self.detail_open {
            return;
        }
        let Some(sel) = self.selected.clone() else {
            return;
        };
        let Some(app) = self.snap.apps.iter().find(|a| a.key == sel).cloned() else {
            return;
        };
        let mut close_req = false;
        let mut block_req = false;
        let mut kill_req = false;
        let mut pref = self.priv_ui.get(&app.key).copied().unwrap_or_default();
        let mut pref_changed = false;
        egui::Panel::right("detail")
            .exact_size(332.0)
            .resizable(false)
            .frame(
                Frame::NONE
                    .fill(theme::ROW)
                    // 面板自身不再留内边距：各分区（滚动区/动作/终端）自己管自己的
                    // 边距，否则终端会被面板边距二次内缩，左右下都对不上 Demo。
                    .inner_margin(Margin {
                        left: 0,
                        right: 0,
                        top: 0,
                        bottom: 0,
                    })
                    .stroke(Stroke::new(1.0, theme::SEP)),
            )
            .show(ui, |ui| {
                // 上半区固定 280px：可选项多了在内部滚动，分割线不跟着上下跑。
                let top_h = (ui.available_height() - DETAIL_BOTTOM_RESERVED).max(120.0);
                egui::ScrollArea::vertical()
                    .id_salt("detail_top")
                    .max_height(top_h)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        // Demo 的 .detail-scroll：padding 16px 12px 16px 16px（上/右/下/左）。
                        Frame::NONE
                            .inner_margin(Margin {
                                left: 16,
                                right: 12,
                                top: 16,
                                bottom: 16,
                            })
                            .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.add(
                                egui::Label::new(
                                    RichText::new(&app.name).size(14.0).color(theme::TEXT),
                                )
                                .truncate(),
                            );
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                // 手绘的关闭叉（Demo 的 .icon-btn 24×24）：不依赖任何字形，跨平台一致
                                let (rect, resp) =
                                    ui.allocate_exact_size(vec2(24.0, 24.0), Sense::click());
                                let c = if resp.hovered() {
                                    theme::TEXT
                                } else {
                                    theme::FAINT
                                };
                                if resp.hovered() {
                                    ui.painter().rect_filled(rect, CornerRadius::same(4), theme::FIELD);
                                    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                                }
                                let r = rect.shrink(7.0);
                                let stroke = Stroke::new(1.4, c);
                                ui.painter()
                                    .line_segment([r.left_top(), r.right_bottom()], stroke);
                                ui.painter()
                                    .line_segment([r.right_top(), r.left_bottom()], stroke);
                                if resp.clicked() {
                                    close_req = true;
                                }
                            });
                        });
                        ui.add_space(2.0);
                        let sub = format!("{} · {}", app.vendor, app.user);
                        ui.horizontal(|ui| {
                            let (label, fg, base) = kind_style(app.kind);
                            egui::Frame::NONE
                                .fill(base.gamma_multiply(0.12))
                                .corner_radius(CornerRadius::same(3))
                                .inner_margin(Margin::symmetric(5, 1))
                                .show(ui, |ui| {
                                    ui.label(RichText::new(label).size(10.5).color(fg));
                                });
                            if app.blocked {
                                egui::Frame::NONE
                                    .fill(theme::DANGER.gamma_multiply(0.16))
                                    .corner_radius(CornerRadius::same(3))
                                    .inner_margin(Margin::symmetric(5, 1))
                                    .show(ui, |ui| {
                                        ui.label(
                                            RichText::new("已拦截").size(10.0).color(theme::DANGER),
                                        );
                                    });
                            }
                            ui.add(
                                egui::Label::new(
                                    RichText::new(&sub).size(11.0).color(theme::FAINT),
                                )
                                .truncate(),
                            )
                            .on_hover_text(&sub);
                        });

                        // 系统服务/核心进程必须写清楚在干什么，避免“看着眼生就关掉”。
                        let role = crate::procdesc::describe(&app.exe, app.kind);
                        if !role.role.is_empty() {
                            ui.add_space(6.0);
                            ui.label(RichText::new("作用").size(10.5).color(theme::FAINT));
                            ui.add(
                                egui::Label::new(
                                    RichText::new(role.role).size(10.5).color(theme::DIM),
                                )
                                .wrap(),
                            );
                        }
                        if let Some(warning) = role.warning {
                            ui.add_space(4.0);
                            ui.add(
                                egui::Label::new(
                                    RichText::new(format!("⚠ {warning}")).size(10.5).color(
                                        if role.critical {
                                            theme::DANGER
                                        } else {
                                            theme::WARN
                                        },
                                    ),
                                )
                                .wrap(),
                            );
                        }

                        ui.add_space(10.0);
                        kv_sep(ui);
                        kv(
                            ui,
                            "发布者",
                            if app.vendor == "未知" { "—" } else { &app.vendor },
                        );
                        kv(ui, "可执行文件", &short_exe(&app.exe));
                        kv(
                            ui,
                            "用户",
                            if app.user.is_empty() {
                                "无法读取（受保护进程）"
                            } else {
                                &app.user
                            },
                        );
                        kv(
                            ui,
                            "状态",
                            if app.blocked {
                                "已拦截（WFP）"
                            } else {
                                "正常"
                            },
                        );
                        ui.horizontal(|ui| {
                            ui.label(RichText::new("端口").size(11.0).color(theme::FAINT));
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                let mut on = app.blocked;
                                if toggle_switch(ui, &mut on) {
                                    block_req = true;
                                }
                                ui.label(
                                    RichText::new(if app.blocked { "已拦截" } else { "拦截" })
                                        .size(11.0)
                                        .color(if app.blocked {
                                            theme::DANGER
                                        } else {
                                            theme::DIM
                                        }),
                                );
                            });
                        });
                        if !app.blocked {
                            ui.horizontal(|ui| {
                                ui.label(RichText::new("长连接").size(11.0).color(theme::FAINT));
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    let mut on = pref.long_conn;
                                    if toggle_switch(ui, &mut on) {
                                        pref.long_conn = on;
                                        pref_changed = true;
                                    }
                                    ui.label(
                                        RichText::new(if pref.long_conn { "后台长连接" } else { "已禁止" })
                                            .size(11.0)
                                            .color(if pref.long_conn { theme::DIM } else { theme::FAINT }),
                                    );
                                });
                            });
                            ui.horizontal(|ui| {
                                ui.label(RichText::new("上行").size(11.0).color(theme::FAINT));
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    let mut on = pref.upload_allowed;
                                    if toggle_switch(ui, &mut on) {
                                        pref.upload_allowed = on;
                                        pref_changed = true;
                                    }
                                    ui.label(
                                        RichText::new(if pref.upload_allowed { "允许上传" } else { "已禁止上传" })
                                            .size(11.0)
                                            .color(if pref.upload_allowed { theme::DIM } else { theme::DANGER }),
                                    );
                                });
                            });
                            if pref.upload_allowed {
                                ui.horizontal(|ui| {
                                    ui.label(RichText::new("上行限速").size(11.0).color(theme::FAINT));
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        let mut on = pref.upload_limit.is_some();
                                        if toggle_switch(ui, &mut on) {
                                            pref.upload_limit = if on { Some(10) } else { None };
                                            pref_changed = true;
                                        }
                                        ui.label(
                                            RichText::new(match pref.upload_limit {
                                                Some(r) => format!("限速 {r} KB/s"),
                                                None => "不限速".into(),
                                            })
                                            .size(11.0)
                                            .color(if pref.upload_limit.is_some() { theme::DIM } else { theme::FAINT }),
                                        );
                                    });
                                });
                                if pref.upload_limit.is_some() {
                                    ui.horizontal(|ui| {
                                        ui.add_space(2.0);
                                        ui.spacing_mut().item_spacing.x = 5.0;
                                        for r in [1u32, 10, 50] {
                                            let active = pref.upload_limit == Some(r);
                                            if limit_chip(ui, &format!("{r} KB/s"), active) {
                                                pref.upload_limit = Some(r);
                                                pref_changed = true;
                                            }
                                        }
                                    });
                                    ui.label(
                                        RichText::new("仅限制上行带宽；握手、ACK 与下行不受影响")
                                            .size(10.0)
                                            .color(theme::FAINT),
                                    );
                                }
                            }
                        }
                        kv(
                            ui,
                            "进程",
                            &format!("{} 个 · PID {}", app.pids.len(), pid_list(&app.pids)),
                        );
                        kv_sep(ui);
                        kv(ui, "累计上行", &human_bytes(app.total_up));
                        kv(ui, "累计下行", &human_bytes(app.total_down));
                            });
                    }); // detail_top

                // 动作固定在滚动区下方：即使当前进程的作用/警告很长，拦截和关闭也永远可见。
                Frame::NONE
                    .inner_margin(Margin {
                        left: 12,
                        right: 12,
                        top: 8,
                        bottom: 8,
                    })
                    .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 11.0;
                    let (label, icon, fg, hint) = if app.blocked {
                        (
                            "解除拦截",
                            ActionIcon::Check,
                            theme::DIM,
                            "解除拦截，恢复这个应用的网络",
                        )
                    } else {
                        (
                            "拦截",
                            ActionIcon::Ban,
                            theme::DANGER,
                            "断掉这个应用的全部网络（出站+入站，可解除）",
                        )
                    };
                    if action_button(ui, icon, label, fg, hint) {
                        block_req = true;
                    }

                    action_divider(ui);

                    // 关闭进程：第一次点变成「确认关闭」，3 秒内再点才真发信号。
                    // 杀进程不可逆，值一步误触的代价比多点一次大得多。
                    let confirming = self
                        .kill_confirm
                        .as_ref()
                        .map(|(k, t)| k == &app.key && *t > std::time::Instant::now())
                        .unwrap_or(false);
                    let (ktext, kfg) = if confirming {
                        ("确认关闭", theme::DANGER)
                    } else {
                        ("关闭进程", theme::WARN)
                    };
                    if action_button(
                        ui,
                        ActionIcon::Power,
                        ktext,
                        kfg,
                        "强制结束该应用的进程（不可撤销）",
                    ) {
                        kill_req = true;
                    }
                });
                }); // end actions frame

                ui.add_space(12.0);
                ui.separator();
                ui.add_space(6.0);

                // tcp / udp 各占一个页签，一次只看一组。组内活跃的排前面——
                // 否则一屏全是闲着的 LISTEN/UNCONN，在传数据的那几条被挤到看不见。
                // Demo：被拦截的应用终端直接空（连接已被切断），不再显示旧连接。
                let (mut tcp, mut udp): (Vec<&Conn>, Vec<&Conn>) = if app.blocked {
                    (Vec::new(), Vec::new())
                } else {
                    (
                        app.conn_list.iter().filter(|c| c.proto == "tcp").collect(),
                        app.conn_list.iter().filter(|c| c.proto != "tcp").collect(),
                    )
                };
                // 排序由方向开关决定：两盏都亮按上下行合计，只亮一盏就按那一个方向。
                // 演示模式不重排：新连接按追加顺序留在底部，视图从下往上滚（新行在底部）。
                let demo_term = self.helper.is_none() && self.snap.privileged;
                if !demo_term {
                    let busy = |a: &&Conn, b: &&Conn| {
                        let ka = conn_metric(a, self.conn_dirs);
                        let kb = conn_metric(b, self.conn_dirs);
                        kb.total_cmp(&ka)
                    };
                    tcp.sort_by(busy);
                    udp.sort_by(busy);
                }

                // 终端窗体：头部（TCP/UDP 开关 + 方向灯）和连接行包在同一块绿底里，
                // 对齐 Demo 的 .terminal-panel（head 和 body 一起）。
                const TERM_HEAD_BODY_GAP: f32 = 6.0;
                // Demo 的 .term-body 固定 148px；连接行填满这个高度，不再吃剩余高度。
                const TERM_BODY_H: f32 = 148.0;

                let mut new_tab: Option<ConnTab> = None;
                let mut toggle_dir: Option<Dir> = None;
                terminal_frame().show(ui, |ui| {
                    // 头部：TCP/UDP 分段开关占一半宽，两盏方向灯各占四分之一（2fr 1fr 1fr）。
                    let head_w = ui.available_width();
                    let gap = 5.0;
                    let seg_w = (head_w - 2.0 * gap) * 0.5;
                    let dir_w = (head_w - 2.0 * gap) * 0.25;
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = gap;
                        if let Some(t) = proto_switch(ui, self.conn_tab, tcp.len(), udp.len(), seg_w) {
                            new_tab = Some(t);
                        }
                        let now = std::time::Instant::now();
                        let fixed = self.blink_fixed;
                        let up = if fixed > 0.0 {
                            fixed
                        } else {
                            blink_level(self.up_blink, now)
                        };
                        let down = if fixed > 0.0 {
                            fixed
                        } else {
                            blink_level(self.down_blink, now)
                        };
                        if term_dir_button(ui, Dir::Up, self.conn_dirs.up, TERM_UP, up, dir_w) {
                            toggle_dir = Some(Dir::Up);
                        }
                        if term_dir_button(ui, Dir::Down, self.conn_dirs.down, TERM_DOWN, down, dir_w) {
                            toggle_dir = Some(Dir::Down);
                        }
                    });
                    ui.add_space(TERM_HEAD_BODY_GAP);

                    let shown: &[&Conn] = if self.conn_tab == ConnTab::Tcp {
                        &tcp
                    } else {
                        &udp
                    };
                    let empty_hint = match self.conn_tab {
                        ConnTab::Tcp => "  没有 tcp 连接",
                        ConnTab::Udp => "  没有 udp 连接",
                    };

                    // 连接行填满固定 148px 的 body（绿底由外层 terminal_frame 提供）。
                    // allocate_ui 只按内容实际高度分配，会塌缩；改用 allocate_exact_size
                    // 硬卡 148px，再 scope 进去画内容。
                    let full_w = ui.available_width();
                    let (body_rect, _) =
                        ui.allocate_exact_size(vec2(full_w, TERM_BODY_H), Sense::hover());
                    ui.scope_builder(
                        egui::UiBuilder::new().max_rect(body_rect),
                        |ui| {
                            if shown.is_empty() {
                                ui.label(
                                    RichText::new(empty_hint)
                                        .monospace()
                                        .size(11.0)
                                        .color(MATRIX_DIM),
                                );
                            } else {
                                // show_rows 只渲染可见范围：浏览器这种几百条连接的应用，
                                // 全量绘制的开销是每帧几千次文字绘制，虚拟化后只剩几十次。
                                egui::ScrollArea::vertical()
                                    .id_salt("connterm")
                                    .auto_shrink([false, false])
                                    .stick_to_bottom(true)
                                    .show_rows(ui, CONN_ROW_H, shown.len(), |ui, range| {
                                        for i in range {
                                            if let Some(c) = shown.get(i) {
                                                conn_row(ui, c);
                                            }
                                        }
                                    });
                            }
                        },
                    );
                });
                if let Some(t) = new_tab {
                    self.conn_tab = t;
                }
                if let Some(d) = toggle_dir {
                    match self.conn_dirs.toggle(d) {
                        Some(next) => self.conn_dirs = next,
                        None => self.notice = Some(("至少保留一个方向显示".into(), theme::WARN)),
                    }
                }
            });

        // 闭包内只置标志，动作在这里做：避免在 UI 闭包里反复借 self。
        if close_req {
            self.detail_open = false;
            self.kill_confirm = None;
        }
        if pref_changed {
            self.priv_ui.insert(app.key.clone(), pref);
        }
        if block_req {
            self.toggle_block(&app);
        }
        if kill_req {
            self.request_kill(&app);
        }
    }
}

/// 把窗口「收进托盘」——Wayland 上其实是最小化。
///
/// winit 0.30 的 wayland 后端：
///   set_visible(false)  → 空实现（源码注释：Not possible on Wayland）
///   set_minimized(false) / focus_window() → 同样被忽略
/// 所以以前发 Visible(false) 在 GNOME/Wayland 上什么都不会发生 ——「点 × 没反应」就是这个。
/// X11 上 Visible(false) 仍然有效，两条都发。
fn hide_to_tray(ctx: &egui::Context) {
    // 只最小化、不 Visible(false)：
    // 真的 unmapped 之后 egui 就不再驱动这一帧的渲染，挂在它下面的浮窗会冻在最后一帧
    // （数字停住比不显示更误导——用户会以为真的没流量）。
    // 最小化时窗口系统会把它收起来，但主 viewport 仍算「存在」，浮窗能继续刷新。
    ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
}

/// 取当前原生窗口的 HWND（Windows 专用）。测试环境拿不到就返回 None。
fn native_hwnd(frame: &eframe::Frame) -> Option<isize> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    match frame.window_handle().ok()?.as_raw() {
        RawWindowHandle::Win32(h) => Some(h.hwnd.get()),
        _ => None,
    }
}

impl eframe::App for Sentinel {
    fn ui(&mut self, ui: &mut Ui, frame: &mut eframe::Frame) {
        self.sync_mini_chrome(frame);
        if let Some(at) = self.qa_box_at {
            if std::time::Instant::now() >= at {
                self.qa_box_at = None;
                eprintln!("QA：到点收成火柴盒形态");
                self.enter_mini(ui.ctx());
                // FWMON_QA_KEEP=1 时停在火柴盒不自动返回，方便验证图标与置顶
                if std::env::var("FWMON_QA_KEEP").is_err() {
                    self.qa_back_at =
                        Some(std::time::Instant::now() + std::time::Duration::from_secs(4));
                }
            }
        }
        self.handle_tray(ui.ctx());

        // 关窗口分两种：
        //   托盘菜单「退出」→ 断开 GUI 会话，服务继续跑
        //   点标题栏的 X    → 收到托盘，采集和拦截继续跑（防火墙本该常驻）
        if ui.ctx().input(|i| i.viewport().close_requested()) {
            match self.close_action() {
                CloseAction::Exit => self.shutdown(),
                CloseAction::Hide => {
                    // 吃掉这次关闭请求，改成隐藏
                    ui.ctx()
                        .send_viewport_cmd(egui::ViewportCommand::CancelClose);
                    if self.mini_mode {
                        // 火柴盒形态下收到关窗：回大窗。
                        // 去"最小化"会把 208×88 的小窗也收起来，用户就没有任何入口了。
                        self.leave_mini(ui.ctx());
                    } else {
                        self.notice =
                            Some(("已收进托盘；从托盘菜单可以真正退出".into(), theme::OK));
                        self.drop_ui_for_background();
                        hide_to_tray(ui.ctx());
                    }
                }
            }
        }

        // 键盘兜底：Ctrl+Q 真退出（断开 GUI 会话）。
        // 鼠标/托盘都有可能失灵，至少留一条一定能走的路。
        if ui
            .ctx()
            .input(|i| i.modifiers.command && i.key_pressed(egui::Key::Q))
        {
            self.shutdown();
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
        }

        // QA：等几秒自动走一次「隐藏」，好让脚本验证收进托盘后还能叫回来。
        // 跟点 X 走的是同一条分支。
        if let Some(at) = self.qa_hide_at {
            if std::time::Instant::now() >= at {
                self.qa_hide_at = None;
                self.drop_ui_for_background();
                hide_to_tray(ui.ctx());
                eprintln!("QA: 已收窗口（Wayland 下是最小化）");
            }
        }
        self.draw(ui);
    }
}

/// 解码内置的应用图标，做成纹理。
///
/// 取出这一帧 egui 自己拍下的截图（如果这一帧有的话）。
fn take_screenshot(ctx: &egui::Context) -> Option<std::sync::Arc<egui::ColorImage>> {
    ctx.input(|i| {
        i.raw.events.iter().find_map(|e| match e {
            egui::Event::Screenshot { image, .. } => Some(image.clone()),
            _ => None,
        })
    })
}

/// 把 egui 的截图写成 PNG（RGBA → PNG，逐字节拷，不做任何缩放）。
fn save_png(path: &str, img: &egui::ColorImage) {
    let [w, h] = img.size;
    let mut rgba = Vec::with_capacity(w * h * 4);
    for px in &img.pixels {
        rgba.extend_from_slice(&[px.r(), px.g(), px.b(), px.a()]);
    }
    let Ok(file) = std::fs::File::create(path) else {
        eprintln!("QA 截图失败：写不了 {path}");
        return;
    };
    let mut enc = png::Encoder::new(std::io::BufWriter::new(file), w as u32, h as u32);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    let Ok(mut writer) = enc.write_header() else {
        eprintln!("QA 截图失败：写 PNG 头失败");
        return;
    };
    if writer.write_image_data(&rgba).is_err() {
        eprintln!("QA 截图失败：写像素失败");
    }
}

/// 用 64×64 的 PNG 而不是 16×16：这块屏幕是 2 倍缩放，17px 的点位实际要 34 像素。
/// 图标本身是矢量，重新导出只要 `rsvg-convert -w 64 -h 64` 一条命令。
fn load_app_icon(ctx: &egui::Context) -> egui::TextureHandle {
    const PNG: &[u8] = include_bytes!("../assets/icon-256.png");

    // 解码失败不能让整个界面起不来：画个空占位就行。
    let img = decode_icon(PNG)
        .unwrap_or_else(|| egui::ColorImage::filled([256, 256], egui::Color32::TRANSPARENT));
    ctx.load_texture("app-icon", img, egui::TextureOptions::LINEAR)
}

/// 把 PNG 解成 egui 要的 RGBA。
///
/// 关键：**不能假设源图是 RGBA**。`rsvg-convert` 遇到不透明的图会存成 RGB（每像素 3 字节），
/// 这时 buffer 是 w*h*3，而 `from_rgba_unmultiplied` 要 w*h*4——它的 assert 是 panic，
/// 不是返回错误，外面的 `unwrap_or_else` 兜不住，整个界面起不来。
/// 换一张 logo 就能踩到，所以这里用 png 自带的转换强制出 RGBA8，并再校验一次长度。
fn decode_icon(png_bytes: &[u8]) -> Option<egui::ColorImage> {
    let mut decoder = png::Decoder::new(png_bytes);
    decoder.set_transformations(
        png::Transformations::normalize_to_color8() | png::Transformations::ALPHA,
    );
    let mut reader = decoder.read_info().ok()?;
    let mut buf = vec![0; reader.output_buffer_size()];
    let info = reader.next_frame(&mut buf).ok()?;

    let (w, h) = (info.width as usize, info.height as usize);
    let want = w * h * 4;
    let got = &buf[..info.buffer_size()];
    if w == 0 || h == 0 || got.len() != want {
        return None;
    }
    Some(egui::ColorImage::from_rgba_unmultiplied([w, h], got))
}

/// 从可执行文件提取真实进程图标（Windows Shell API）。
/// 返回 RGBA；拿不到（文件不存在、无颜色位图）就返回 None，上层退回占位图标。
#[cfg(windows)]
fn extract_exe_icon(exe: &str) -> Option<egui::ColorImage> {
    use std::mem::{size_of, zeroed};
    use windows::core::PCWSTR;
    use windows::Win32::Graphics::Gdi::{
        CreateCompatibleDC, DeleteDC, DeleteObject, GetDIBits, GetObjectW, BITMAP, BITMAPINFO,
        BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS,
    };
    use windows::Win32::Storage::FileSystem::FILE_FLAGS_AND_ATTRIBUTES;
    use windows::Win32::UI::Shell::{SHGetFileInfoW, SHFILEINFOW, SHGFI_ICON, SHGFI_LARGEICON};
    use windows::Win32::UI::WindowsAndMessaging::{DestroyIcon, GetIconInfo, ICONINFO};

    let wide: Vec<u16> = exe.encode_utf16().chain(std::iter::once(0)).collect();
    let mut shfi: SHFILEINFOW = unsafe { zeroed() };
    let ret = unsafe {
        SHGetFileInfoW(
            PCWSTR(wide.as_ptr()),
            FILE_FLAGS_AND_ATTRIBUTES(0),
            Some(&mut shfi),
            size_of::<SHFILEINFOW>() as u32,
            SHGFI_ICON | SHGFI_LARGEICON,
        )
    };
    if ret == 0 || shfi.hIcon.0.is_null() {
        return None;
    }
    let hicon = shfi.hIcon;

    let mut info: ICONINFO = unsafe { zeroed() };
    if unsafe { GetIconInfo(hicon, &mut info) }.is_err() {
        let _ = unsafe { DestroyIcon(hicon) };
        return None;
    }
    // 只有单色图标时 hbmColor 为空，少见；这种退回占位即可。
    if info.hbmColor.0.is_null() {
        unsafe {
            let _ = DeleteObject(info.hbmMask.into());
            let _ = DestroyIcon(hicon);
        }
        return None;
    }

    let mut bmp: BITMAP = unsafe { zeroed() };
    unsafe {
        GetObjectW(
            info.hbmColor.into(),
            size_of::<BITMAP>() as i32,
            Some(&mut bmp as *mut _ as *mut core::ffi::c_void),
        );
    }
    let w = bmp.bmWidth;
    let h = bmp.bmHeight.abs();
    if w <= 0 || h <= 0 || w > 256 || h > 256 {
        unsafe {
            let _ = DeleteObject(info.hbmColor.into());
            let _ = DeleteObject(info.hbmMask.into());
            let _ = DestroyIcon(hicon);
        }
        return None;
    }

    let hdc = unsafe { CreateCompatibleDC(None) };
    if hdc.0.is_null() {
        unsafe {
            let _ = DeleteObject(info.hbmColor.into());
            let _ = DeleteObject(info.hbmMask.into());
            let _ = DestroyIcon(hicon);
        }
        return None;
    }

    let mut bih: BITMAPINFOHEADER = unsafe { zeroed() };
    bih.biSize = size_of::<BITMAPINFOHEADER>() as u32;
    bih.biWidth = w;
    bih.biHeight = -h; // 顶向下，GetDIBits 直接给出正向行序
    bih.biPlanes = 1;
    bih.biBitCount = 32;
    bih.biCompression = BI_RGB.0;
    let mut bi: BITMAPINFO = unsafe { zeroed() };
    bi.bmiHeader = bih;

    // 颜色位图：32bpp，内存序 BGRA。
    let mut color = vec![0u8; (w * h * 4) as usize];
    unsafe {
        GetDIBits(
            hdc,
            info.hbmColor,
            0,
            h as u32,
            Some(color.as_mut_ptr() as *mut core::ffi::c_void),
            &mut bi,
            DIB_RGB_COLORS,
        );
    }

    // 遮罩位图：1bpp，行按 DWORD 对齐。1 = 不透明。
    let mut bih_m = bih;
    bih_m.biBitCount = 1;
    let mut bi_m = bi;
    bi_m.bmiHeader = bih_m;
    let mask_stride = ((w + 31) / 32 * 4) as usize;
    let mut mask = vec![0u8; mask_stride * h as usize];
    unsafe {
        GetDIBits(
            hdc,
            info.hbmMask,
            0,
            h as u32,
            Some(mask.as_mut_ptr() as *mut core::ffi::c_void),
            &mut bi_m,
            DIB_RGB_COLORS,
        );
    }

    unsafe {
        let _ = DeleteDC(hdc);
        let _ = DeleteObject(info.hbmColor.into());
        let _ = DeleteObject(info.hbmMask.into());
        let _ = DestroyIcon(hicon);
    }

    // BGRA → RGBA，alpha 取自遮罩。
    let mut rgba = vec![0u8; (w * h * 4) as usize];
    for y in 0..h as usize {
        for x in 0..w as usize {
            let src = (y * w as usize + x) * 4;
            let bit = (mask[y * mask_stride + x / 8] >> (7 - (x % 8))) & 1;
            let dst = (y * w as usize + x) * 4;
            rgba[dst] = color[src + 2]; // R
            rgba[dst + 1] = color[src + 1]; // G
            rgba[dst + 2] = color[src]; // B
            // 遮罩 GetDIBits 在部分图标上会拿到全 0（图标就全透明）。
            // 退回「黑 = 透明」启发式兜底：非黑像素一律不透明，保证图标可见。
            let is_black = color[src] == 0 && color[src + 1] == 0 && color[src + 2] == 0;
            rgba[dst + 3] = if bit != 0 || !is_black { 255 } else { 0 };
        }
    }
    Some(egui::ColorImage::from_rgba_unmultiplied(
        [w as usize, h as usize],
        &rgba,
    ))
}

#[cfg(not(windows))]
fn extract_exe_icon(_exe: &str) -> Option<egui::ColorImage> {
    None
}

/// 画表头，返回被点中的排序列（没点返回 None）。
///
/// 只有「应用」和「带宽」两列可点：前者按名字排，后者按当前带宽排；
/// 再点一次回到默认的累计流量顺序。
fn header_row(ui: &mut Ui, cols: Cols, sort: SortBy) -> Option<SortBy> {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 31.0), Sense::hover());
    ui.painter().rect_filled(rect, 0.0, Color32::from_rgb(0x33, 0x37, 0x33));
    let y = rect.center().y;
    let base = rect.left();
    let mut clicked = None;

    for (x, w, label, right, col) in [
        (cols.name_x, cols.name_w, "进程 / 服务", false, Some(SortBy::Name)),
        (cols.vendor_x, cols.vendor_w, "厂商", false, None),
        (cols.user_x, cols.user_w, "用户", false, None),
        (cols.port_x, cols.port_w, "端口", true, None),
        (cols.up_x, cols.up_w, "上行", true, None),
        (cols.down_x, cols.down_w, "下行", true, None),
        (cols.bw_x, cols.bw_w, "带宽", true, Some(SortBy::Rate)),
    ] {
        let active = col.is_some() && col == Some(sort);
        let color = if active { theme::TEXT } else { theme::FAINT };
        let align = if right {
            Align2::RIGHT_CENTER
        } else {
            Align2::LEFT_CENTER
        };
        let px = if right { base + x + w - 6.0 } else { base + x };
        ui.painter()
            .text(pos2(px, y), align, label, FontId::proportional(11.0), color);

        if let Some(target) = col {
            // 可点列整段都是热区，不用瞄准文字
            let hit = Rect::from_min_size(pos2(base + x, rect.top()), vec2(w, rect.height()));
            let resp = ui.interact(hit, ui.id().with(("head", label)), Sense::click());
            if resp.hovered() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            }
            resp.widget_info(|| {
                egui::WidgetInfo::labeled(
                    egui::WidgetType::Button,
                    true,
                    format!("{label}：按此排序"),
                )
            });
            if resp.clicked() {
                // 点已经在用的那一列 = 退回默认顺序
                clicked = Some(if active { SortBy::Flow } else { target });
            }
            if active {
                // 排序标记紧挨着列名：左对齐列放文字右边，右对齐列放文字左边。
                let mx = if right { px - 24.0 } else { px + 24.0 };
                sort_mark(ui.painter(), mx, y, target == SortBy::Name, theme::TEXT);
            }
        }
    }
    ui.painter().text(
        pos2(base + cols.wave_x, y),
        Align2::LEFT_CENTER,
        "网络占用（近 1 分钟）",
        FontId::proportional(11.0),
        theme::FAINT,
    );
    clicked
}

/// 表头上的小三角：指示这一列正在排序，以及升/降。
fn sort_mark(p: &egui::Painter, x: f32, y: f32, ascending: bool, color: Color32) {
    let s = 3.0;
    let pts = if ascending {
        vec![pos2(x, y + s), pos2(x + s, y - s), pos2(x + 2.0 * s, y + s)]
    } else {
        vec![pos2(x, y - s), pos2(x + s, y + s), pos2(x + 2.0 * s, y - s)]
    };
    p.add(egui::Shape::convex_polygon(pts, color, Stroke::NONE));
}

#[allow(clippy::too_many_arguments)]
/// 类型徽标的 (标签, 文字色, 底/边基准色)。对齐 Demo 的 .kind-app/.kind-svc/.kind-sys。
fn kind_style(kind: AppKind) -> (&'static str, Color32, Color32) {
    match kind {
        AppKind::App => (
            "应用",
            Color32::from_rgb(0xb8, 0xd8, 0xae),
            Color32::from_rgb(0x8f, 0xc9, 0x9b),
        ),
        AppKind::Service => (
            "服务",
            Color32::from_rgb(0xe0, 0xc2, 0x7c),
            Color32::from_rgb(0xe0, 0xa9, 0x4a),
        ),
        AppKind::System => (
            "系统",
            Color32::from_rgb(0xb6, 0xc6, 0xde),
            Color32::from_rgb(0x91, 0xb6, 0xe2),
        ),
    }
}

/// 表格行里的紧凑类型徽标。返回它占用的宽度（含徽标本身）。
fn kind_badge(ui: &Ui, kind: AppKind, x: f32, y: f32) -> f32 {
    let (label, fg, base) = kind_style(kind);
    let font = FontId::proportional(10.5);
    let tw = ui
        .painter()
        .layout_no_wrap(label.to_owned(), font.clone(), fg)
        .size()
        .x;
    let w = tw + 10.0; // padding 0 5px
    let h = 15.0;
    let rect = Rect::from_min_size(pos2(x, y - h * 0.5), vec2(w, h));
    let p = ui.painter();
    p.rect_filled(rect, CornerRadius::same(3), base.gamma_multiply(0.12));
    p.rect_stroke(
        rect,
        CornerRadius::same(3),
        Stroke::new(1.0, base.gamma_multiply(0.25)),
        StrokeKind::Inside,
    );
    p.text(rect.center(), Align2::CENTER_CENTER, label, font, fg);
    w
}

/// 名字列里的应用图标：有真实进程图标就用纹理，没有就退回按名字配色的占位。
fn app_icon(ui: &Ui, tex: Option<&egui::TextureHandle>, name: &str, x: f32, y: f32) -> f32 {
    let r = Rect::from_center_size(pos2(x + 10.0, y), vec2(20.0, 20.0));
    let p = ui.painter();
    match tex {
        Some(t) => {
            p.image(
                t.id(),
                r,
                Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                Color32::WHITE,
            );
        }
        None => {
            let (bg, glyph, fg) = placeholder_icon(name);
            p.rect_filled(r, CornerRadius::same(4), bg);
            let size = if glyph.len() > 2 { 7.5 } else { 10.0 };
            p.text(
                r.center(),
                Align2::CENTER_CENTER,
                glyph,
                FontId::proportional(size),
                fg,
            );
        }
    }
    21.0
}

/// 占位图标的配色与字形（真实图标提取不到时用）。按常见进程名给一眼可辨的记号。
fn placeholder_icon(name: &str) -> (Color32, &'static str, Color32) {
    let lower = name.to_lowercase();
    if lower.contains("chrome") {
        (Color32::from_rgb(0x2b, 0x5a, 0x3a), "C", Color32::from_rgb(0xf3, 0xf5, 0xf2))
    } else if lower.contains("weixin") || lower.contains("wechat") {
        (Color32::from_rgb(0x07, 0xc1, 0x60), "微", Color32::WHITE)
    } else if lower.contains("feishu") {
        (Color32::from_rgb(0x33, 0x70, 0xff), "飞", Color32::WHITE)
    } else if lower.contains("python") {
        (Color32::from_rgb(0x2b, 0x3a, 0x55), "Py", Color32::from_rgb(0xff, 0xd4, 0x3b))
    } else if lower.contains("tim") {
        (Color32::from_rgb(0x12, 0xb7, 0xf5), "T", Color32::WHITE)
    } else if lower.contains("wps") {
        (Color32::from_rgb(0xd9, 0x4b, 0x3d), "W", Color32::WHITE)
    } else if lower.contains("360") {
        (Color32::from_rgb(0x2f, 0x9e, 0x44), "360", Color32::WHITE)
    } else if lower.contains("spool") {
        (Color32::from_rgb(0x4a, 0x43, 0x36), "印", Color32::from_rgb(0xf0, 0xe0, 0xb8))
    } else if lower.contains("svchost") || lower.contains("system") || lower.contains("csrss") {
        (Color32::from_rgb(0x3a, 0x46, 0x58), "系", Color32::from_rgb(0xdf, 0xe8, 0xf5))
    } else {
        (Color32::from_rgb(0x44, 0x50, 0x4a), "▣", Color32::from_rgb(0xd7, 0xe2, 0xd8))
    }
}

fn cell_text(ui: &Ui, x: f32, y: f32, w: f32, text: &str, color: Color32, right: bool, size: f32) {
    let (pos, align) = if right {
        (pos2(x + w, y), Align2::RIGHT_CENTER)
    } else {
        (pos2(x, y), Align2::LEFT_CENTER)
    };
    // 手动截断：egui 的 painter.text 不做省略号，长文本会捅到下一列去。
    let shown = fit_text(text, w, size);
    ui.painter()
        .text(pos, align, shown, FontId::proportional(size), color);
}

fn cell_num(ui: &Ui, x: f32, y: f32, w: f32, text: &str, color: Color32) {
    // 右对齐贴住列右边界，数值变长只往左长，永远不会挤到前一列里去。
    ui.painter().text(
        pos2(x + w, y),
        Align2::RIGHT_CENTER,
        text,
        FontId::monospace(10.5),
        color,
    );
}

/// 一个字符在给定字号下的大致宽度。
///
/// ASCII 按 0.62×size 估（现行字体实测口径），其余（中文、CJK 标点、全角符号）
/// 按 1.0×size —— 按拉丁宽度数中文会让定宽列整列失守：`微信开发者工具` 这种
/// 名字用拉丁口径截到 20 字，实际画出来宽 240px，而列只有 154px，直接压到「厂商」上。
fn char_w(c: char, size: f32) -> f32 {
    if c.is_ascii() {
        size * 0.62
    } else {
        size
    }
}

/// 把文本截到 w 像素以内，超出部分用 ASCII `..` 收尾。
///
/// 不能用 `…`：它在 CJK 字体里是全角，宽度约翻倍，会把右边的状态列顶歪
/// （连接列表那一列早就是这个结论，这里统一口径）。
fn fit_text(s: &str, w: f32, size: f32) -> String {
    if s.chars().map(|c| char_w(c, size)).sum::<f32>() <= w {
        return s.to_string();
    }
    // 先给 ".." 留出位置，再往里塞字符，保证结果严格不超过 w。
    let budget = (w - 2.0 * char_w('.', size)).max(0.0);
    let mut used = 0.0;
    let mut out = String::new();
    for c in s.chars() {
        let cw = char_w(c, size);
        if used + cw > budget {
            break;
        }
        used += cw;
        out.push(c);
    }
    out.push_str("..");
    out
}

fn sparkline(ui: &Ui, rect: Rect, up: &[f64], down: &[f64], blocked: bool) {
    let painter = ui.painter();
    // Demo 的 .wave：单条折线，正常蓝 #7fa8d9，被拦截红 #c98787。
    let color = if blocked {
        Color32::from_rgb(0xc9, 0x87, 0x87)
    } else {
        Color32::from_rgb(0x7f, 0xa8, 0xd9)
    };
    let max = up
        .iter()
        .chain(down.iter())
        .fold(1024.0_f64, |a, b| a.max(*b));
    let step = rect.width() / (WAVE_LEN - 1) as f32;
    let n = up.len();
    if n < 2 {
        return;
    }
    // 右对齐：最新采样永远贴着右边，数据不够时左边留白，波形不会横向伸缩。
    let x0 = rect.right() - (n - 1) as f32 * step;
    let mut prev: Option<Pos2> = None;
    for i in 0..n {
        let v = up[i] + down[i];
        let h = ((v / max).clamp(0.0, 1.0) as f32) * rect.height();
        let p = pos2(x0 + i as f32 * step, rect.bottom() - h);
        if let Some(q) = prev {
            painter.line_segment([q, p], Stroke::new(1.2, color));
        }
        prev = Some(p);
    }
}

/// 读数块里的一行：图标贴左、数值右对齐到单位区左侧、单位贴右端。
///
/// 三行共用同一块矩形，图标自然对齐成一竖列，数值右端也对齐成一竖列。
#[allow(dead_code)]
fn rate_line(p: &egui::Painter, block: Rect, row: usize, label: &str, bps: f64, color: Color32) {
    let (v, u) = human_rate(bps);
    let cy = block.top() + RATE_LINE_H * (row as f32 + 0.5);
    p.text(
        pos2(block.left(), cy),
        Align2::LEFT_CENTER,
        label,
        FontId::proportional(10.5),
        color,
    );
    // 数值右端、单位右端各自对齐到固定竖线。
    // 单位若是左对齐，"B/s"(3 字符) 和 "MB/s"(4 字符) 会让整行右端差一个字符宽，
    // 三行看着就参差——所以要两边都往右顶。
    p.text(
        pos2(block.right() - SLOT_UNIT, cy),
        Align2::RIGHT_CENTER,
        v,
        FontId::monospace(10.5),
        color,
    );
    p.text(
        pos2(block.right(), cy),
        Align2::RIGHT_CENTER,
        u,
        FontId::monospace(10.5),
        color,
    );
}

/// 总览波形：两条线叠画（上行蓝、下行绿）+ 三道淡网格。
///
/// 归一化用窗口内峰值，不写绝对刻度：这是「波动记录仪」，看的是形状和相对高低；
/// 绝对数在上面一行用等宽字写着，两边各司其职。
fn traffic_chart(p: &egui::Painter, rect: Rect, up: &[f64], down: &[f64]) {
    // 网格：Demo 用 33×23 的十字网格（在 1000×116 的 viewBox 里），换算到实际卡片。
    let grid = Color32::from_rgb(0x25, 0x2b, 0x25);
    let cell_w = rect.width() / 30.0;
    let cell_h = rect.height() / 5.0;
    let mut gx = rect.left();
    while gx <= rect.right() {
        p.line_segment(
            [pos2(gx, rect.top()), pos2(gx, rect.bottom())],
            Stroke::new(1.0, grid),
        );
        gx += cell_w;
    }
    let mut gy = rect.top();
    while gy <= rect.bottom() {
        p.line_segment(
            [pos2(rect.left(), gy), pos2(rect.right(), gy)],
            Stroke::new(1.0, grid),
        );
        gy += cell_h;
    }

    let max = up
        .iter()
        .chain(down.iter())
        .fold(1024.0_f64, |a, b| a.max(*b));
    let step = rect.width() / (WAVE_LEN - 1) as f32;

    // 波形只占下部约 62%：顶部留给「全机流量 · 近 1 分钟」和 ↑/↓ 速率文字，
    // 别让波形顶到容器顶部盖住文字（Demo 里波形 y 在 40..102，顶部是空的）。
    let wave_h = rect.height() * 0.62;

    // Demo 的 polyline：上行 #8fb3dd 宽 1.4，下行 #9bc9a9 宽 1.2。
    for (vals, color, width) in [
        (up, Color32::from_rgb(0x8f, 0xb3, 0xdd), 1.4_f32),
        (down, Color32::from_rgb(0x9b, 0xc9, 0xa9), 1.2_f32),
    ] {
        let n = vals.len();
        if n < 2 {
            continue;
        }
        let x0 = rect.right() - (n - 1) as f32 * step;
        let mut prev: Option<Pos2> = None;
        for (i, v) in vals.iter().enumerate() {
            let h = ((v / max).clamp(0.0, 1.0) as f32) * wave_h;
            let pt = pos2(x0 + i as f32 * step, rect.bottom() - h);
            if let Some(q) = prev {
                p.line_segment([q, pt], Stroke::new(width, color));
            }
            prev = Some(pt);
        }
    }
}

/// 只显示第一个端口，其余折成 +N。
/// 之前是「5672 25…」，那个 25 看起来像端口 25——省略号截断在数字列里会骗人。
fn ports_text(app: &AppNet) -> String {
    match app.listen_ports.first() {
        None => "—".into(),
        Some(first) => {
            let rest = app.listen_ports.len() - 1;
            if rest == 0 {
                first.to_string()
            } else {
                format!("{first} +{rest}")
            }
        }
    }
}

fn pid_list(pids: &[i32]) -> String {
    let mut s: Vec<String> = pids.iter().take(4).map(|p| p.to_string()).collect();
    if pids.len() > 4 {
        s.push("…".into());
    }
    s.join(" ")
}

fn short_user(user: &str) -> &str {
    user.rsplit_once('\\').map(|(_, name)| name).unwrap_or(user)
}

fn short_exe(exe: &str) -> String {
    let home = std::env::var("HOME").unwrap_or_default();
    let mut s = if !home.is_empty() && exe.starts_with(&home) {
        exe.replacen(&home, "~", 1)
    } else {
        exe.to_string()
    };
    if s.chars().count() > 40 {
        let head: String = s.chars().take(18).collect();
        let tail: String = s
            .chars()
            .rev()
            .take(18)
            .collect::<String>()
            .chars()
            .rev()
            .collect();
        s = format!("{head}…{tail}");
    }
    s
}

/// 详情卡里的「终端」窗体：比面板深一档的底（对齐 Demo 的 .terminal-panel，无描边，
/// 顶部的分割线由上面的 separator 给出），靠等宽字体和紧行距成像。
fn terminal_frame() -> Frame {
    Frame::NONE
        .fill(MATRIX_BG)
        // 终端贴底：底部不留边距（用户要求「到底、不悬浮」），只留左/右 12、上 8。
        .inner_margin(Margin {
            left: 12,
            right: 12,
            top: 8,
            bottom: 0,
        })
}

/// 「关闭进程」的二次确认状态机。
/// 杀进程不可逆，第一次点只上膛，3 秒内再点才开火；超时就自动卸下。
#[derive(Debug, PartialEq)]
enum KillStep {
    /// 上膛：记录到期时刻
    Arm(std::time::Instant),
    /// 开火
    Fire,
}

fn kill_step(
    armed: Option<&(String, std::time::Instant)>,
    key: &str,
    now: std::time::Instant,
) -> KillStep {
    match armed {
        Some((k, until)) if k == key && *until > now => KillStep::Fire,
        _ => KillStep::Arm(now + std::time::Duration::from_secs(3)),
    }
}

/// 详情卡里的动作图标。
#[derive(Clone, Copy, PartialEq)]
enum ActionIcon {
    /// 禁止符：圈 + 斜杠。表达「切断」。
    Ban,
    /// 圈 + 勾：表达「恢复 / 解除」。
    Check,
    /// 电源符：上方留缺口的圆弧 + 一根竖线。表达「关掉」。
    Power,
}

/// 圆弧上均匀取点（egui 没有现成的 arc，`Shape::line` 拼折线即可）。
fn arc_points(center: Pos2, radius: f32, start_deg: f32, end_deg: f32, steps: usize) -> Vec<Pos2> {
    (0..=steps)
        .map(|i| {
            let t = i as f32 / steps as f32;
            let a = (start_deg + (end_deg - start_deg) * t).to_radians();
            pos2(center.x + radius * a.cos(), center.y + radius * a.sin())
        })
        .collect()
}

/// 行内状态徽标的类型：上行限速 / 后台长连接 / 四类传感器。
/// 全部按 Demo 的 stroke 型 SVG（24×24 viewBox）逐笔描出来，不再用「↑ / 链 / 麦摄位加」文字。
#[derive(Clone, Copy)]
enum RowGlyph {
    Upload,
    Link,
    Mic,
    Camera,
    Location,
    Accel,
}

/// 在 `rect` 里画一枚行内状态图标。坐标按 Demo 的 24×24 viewBox 等比缩放。
fn paint_row_glyph(p: &egui::Painter, rect: Rect, glyph: RowGlyph, color: Color32) {
    let m = |x: f32, y: f32| {
        pos2(
            rect.left() + x / 24.0 * rect.width(),
            rect.top() + y / 24.0 * rect.height(),
        )
    };
    let stroke = Stroke::new(1.5, color);
    match glyph {
        RowGlyph::Upload => {
            // ↑：竖线 + 箭头两撇 + 底部横线（Demo 的 UP_SVG）
            p.line_segment([m(12.0, 19.0), m(12.0, 5.0)], stroke);
            p.add(egui::Shape::line(vec![m(6.5, 10.5), m(12.0, 5.0), m(17.5, 10.5)], stroke));
            p.line_segment([m(6.0, 21.0), m(18.0, 21.0)], Stroke::new(1.0, color.gamma_multiply(0.55)));
        }
        RowGlyph::Link => {
            // 长连接：两个水平互扣的链环（一眼能认出是「链接」）
            let r = rect.width() * 4.5 / 24.0;
            p.circle_stroke(m(9.5, 12.0), r, stroke);
            p.circle_stroke(m(14.5, 12.0), r, stroke);
        }
        RowGlyph::Mic => {
            // 麦克风：胶囊 + 上弧 + 柄 + 底座
            p.rect_stroke(
                Rect::from_min_max(m(9.0, 3.0), m(15.0, 15.0)),
                CornerRadius::same(2),
                stroke,
                StrokeKind::Inside,
            );
            let center = m(12.0, 11.0);
            let radius = rect.width() * 7.0 / 24.0;
            p.add(egui::Shape::line(arc_points(center, radius, 0.0, 180.0, 20), stroke));
            p.line_segment([m(12.0, 18.0), m(12.0, 21.0)], stroke);
            p.line_segment([m(8.0, 21.0), m(16.0, 21.0)], stroke);
        }
        RowGlyph::Camera => {
            // 摄像头：机身 + 右侧取景器折角
            p.rect_stroke(
                Rect::from_min_max(m(3.0, 6.0), m(16.0, 18.0)),
                CornerRadius::same(1),
                stroke,
                StrokeKind::Inside,
            );
            p.add(egui::Shape::line(
                vec![m(16.0, 10.0), m(21.0, 7.0), m(21.0, 17.0), m(16.0, 14.0)],
                stroke,
            ));
        }
        RowGlyph::Location => {
            // 定位：水滴（圆 + 两条到尖点的切线）+ 中心小圆
            let center = m(12.0, 9.0);
            let radius = rect.width() * 7.0 / 24.0;
            p.circle_stroke(center, radius, stroke);
            p.line_segment([m(12.0, 21.0), m(5.0, 9.0)], stroke);
            p.line_segment([m(12.0, 21.0), m(19.0, 9.0)], stroke);
            p.circle_stroke(center, rect.width() * 2.4 / 24.0, stroke);
        }
        RowGlyph::Accel => {
            // 加速度：坐标轴 + 折线
            p.line_segment([m(4.0, 18.0), m(4.0, 6.0)], stroke);
            p.line_segment([m(4.0, 18.0), m(20.0, 18.0)], stroke);
            p.add(egui::Shape::line(
                vec![m(7.0, 14.0), m(10.0, 10.0), m(13.0, 13.0), m(18.0, 7.0)],
                stroke,
            ));
        }
    }
}

/// 画一个动作图标。线宽 1.5、端点圆头（`Shape::line` 自带），与窗口按钮同一支笔。
fn paint_action_icon(p: &egui::Painter, r: Rect, icon: ActionIcon, color: Color32) {
    let c = r.center();
    let stroke = Stroke::new(1.5, color);
    match icon {
        ActionIcon::Ban => {
            p.circle_stroke(c, 6.0, stroke);
            // 斜杠穿过整圈：禁止符的惯例是斜穿，不是斜撑在里面
            let d = 6.0 * std::f32::consts::FRAC_1_SQRT_2;
            p.line_segment([pos2(c.x - d, c.y + d), pos2(c.x + d, c.y - d)], stroke);
        }
        ActionIcon::Check => {
            p.circle_stroke(c, 6.0, stroke);
            p.line_segment(
                [pos2(c.x - 2.8, c.y + 0.1), pos2(c.x - 0.7, c.y + 2.2)],
                stroke,
            );
            p.line_segment(
                [pos2(c.x - 0.7, c.y + 2.2), pos2(c.x + 3.0, c.y - 2.3)],
                stroke,
            );
        }
        ActionIcon::Power => {
            // -60° → 240°（递增，经底部绕行）：缺口留在正上方，竖线从缺口穿进去。
            // 写成 300°→240° 递减会绕过顶部，缺口跑到下面，看着像下巴而不是电源键。
            p.add(egui::Shape::line(
                arc_points(c, 6.0, -60.0, 240.0, 24),
                stroke,
            ));
            p.line_segment([pos2(c.x, c.y - 8.5), pos2(c.x, c.y - 1.5)], stroke);
        }
    }
}

/// 详情卡里的动作按钮：左侧图标 + 文字，高 30，宽度按内容自适应。
///
/// 不用 `Button` 是因为要把图标和文字当成一组固定间距排版：`Button` 的图文混排
/// 会各自加 padding，两个按钮的图标位置对不齐。
/// 两个幽灵动作之间的低对比度竖线。详情卡和右键菜单共用。
fn action_divider(ui: &mut Ui) {
    ui.label(
        RichText::new("|")
            .size(11.5)
            .color(theme::FAINT.gamma_multiply(0.45)),
    );
}

fn action_button(ui: &mut Ui, icon: ActionIcon, label: &str, fg: Color32, hint: &str) -> bool {
    let font = FontId::proportional(11.5);
    let tw = ui
        .painter()
        .layout_no_wrap(label.to_owned(), font.clone(), fg)
        .size()
        .x;
    const ICON: f32 = 14.0;
    const GAP: f32 = 7.0;
    // 幽灵动作：没有底板、没有边框，只有图标 + 中文。
    // 命中区仍然按整行给，鼠标/读屏不用去戳 14px 的小图标。
    let (rect, resp) = ui.allocate_exact_size(vec2(ICON + GAP + tw, 22.0), Sense::click());
    let color = if resp.hovered() {
        mix_color(fg, Color32::WHITE, 0.22)
    } else {
        fg
    };
    let p = ui.painter();
    let icon_rect = Rect::from_center_size(
        pos2(rect.left() + ICON * 0.5, rect.center().y),
        vec2(ICON, ICON),
    );
    paint_action_icon(p, icon_rect, icon, color);
    p.text(
        pos2(rect.left() + ICON + GAP, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        font,
        color,
    );
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    // 自绘按钮也要给屏幕阅读器一个名字，否则整张详情卡对辅助技术是隐形的。
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, label));
    resp.on_hover_text(hint).clicked()
}

/// 标题栏右侧的窗口按钮。手绘，不依赖字体。
#[derive(Clone, Copy, PartialEq)]
enum WinBtn {
    Min,
    Max,
    Close,
    /// 收进火柴盒（与浮窗右上角那个「弹出去」图标成对）
    Mini,
}

fn win_button(ui: &mut Ui, kind: WinBtn) -> bool {
    let (rect, resp) = ui.allocate_exact_size(vec2(28.0, 26.0), Sense::click());
    let bg = if resp.hovered() {
        if kind == WinBtn::Close {
            Color32::from_rgb(0xc0, 0x3a, 0x3a)
        } else {
            theme::ROW_HOVER
        }
    } else {
        Color32::TRANSPARENT
    };
    let p = ui.painter();
    if bg != Color32::TRANSPARENT {
        p.rect_filled(rect, CornerRadius::same(2), bg);
    }
    let c = if resp.hovered() {
        theme::TEXT
    } else {
        theme::DIM
    };
    let stroke = Stroke::new(1.2, c);
    let r = rect.shrink(9.0);
    match kind {
        WinBtn::Min => {
            p.line_segment(
                [pos2(r.left(), r.center().y), pos2(r.right(), r.center().y)],
                stroke,
            );
        }
        WinBtn::Max => {
            p.rect_stroke(r, CornerRadius::same(0), stroke, StrokeKind::Inside);
        }
        WinBtn::Close => {
            p.line_segment([r.left_top(), r.right_bottom()], stroke);
            p.line_segment([r.right_top(), r.left_bottom()], stroke);
        }
        WinBtn::Mini => {
            // 中心实心块 + 四个角标（取景框）。块被框在四角里 = 收进火柴盒；
            // 浮窗那个是「同一个块 + 四角向外的射线」= 弹出去。两块互为反相，成套。
            //
            // 不用完整方框：那样跟旁边的「最大化」空方框几乎一样，一眼分不出。
            let ctr = r.center();
            let half = r.height() * 0.26;
            p.rect_filled(
                Rect::from_center_size(ctr, vec2(half * 2.0, half * 2.0)),
                CornerRadius::same(0),
                c,
            );
            let arm = r.height() * 0.30;
            let off = vec2(r.width() * 0.5, r.height() * 0.5);
            for (sx, sy) in [(-1.0, -1.0), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)] {
                let corner = pos2(ctr.x + sx * off.x, ctr.y + sy * off.y);
                p.line_segment([corner, pos2(corner.x - sx * arm, corner.y)], stroke);
                p.line_segment([corner, pos2(corner.x, corner.y - sy * arm)], stroke);
            }
        }
    }
    resp.clicked()
}

/// 灯的脉冲强度：点亮那一刻是 1，之后按 LED 余电衰减，过完 BLINK_MS 归零。
///
/// 用指数衰减而不是线性：二极管断电后亮度是先快后慢掉的，
/// 线性看起来像「有人在慢慢调光」，不像灯。
fn blink_level(at: Option<std::time::Instant>, now: std::time::Instant) -> f32 {
    let Some(t0) = at else { return 0.0 };
    let ms = now.saturating_duration_since(t0).as_millis() as f32;
    if ms >= BLINK_MS {
        return 0.0;
    }
    (-4.0 * (ms / BLINK_MS)).exp()
}

/// 两个颜色按 t 混合（0 = 全 a，1 = 全 b）。
fn mix_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let f = |x: u8, y: u8| {
        (x as f32 + (y as f32 - x as f32) * t)
            .round()
            .clamp(0.0, 255.0) as u8
    };
    Color32::from_rgb(f(a.r(), b.r()), f(a.g(), b.g()), f(a.b(), b.b()))
}

/// 灯泡颜色：**不亮就是深灰**，亮起来才是方向色（浅蓝 / 浅绿）。
///
/// 亮色往白提三成五：真实的二极管点亮时中心发白，但还会留着本来的色相——
/// 提太多两盏灯就白成一片、分不出谁在闪；不提又暗得像没通电。
fn lamp_color(dir: Color32, blink: f32) -> Color32 {
    let lit = mix_color(dir, Color32::WHITE, 0.35);
    mix_color(LAMP_OFF, lit, blink.clamp(0.0, 1.0))
}

/// TCP/UDP 分段开关：会滑动的滑块 + 两个等宽标签，点哪边滑到哪边。
fn proto_switch(ui: &mut Ui, tab: ConnTab, tcp_n: usize, udp_n: usize, w: f32) -> Option<ConnTab> {
    let h = 24.0;
    let (rect, resp) = ui.allocate_exact_size(vec2(w, h), Sense::click());
    let half = rect.width() / 2.0;
    let p = ui.painter();

    // 外框 + 底色（对齐 Demo 的 .proto-switch）
    p.rect(
        rect,
        CornerRadius::same(4),
        Color32::from_rgb(0x15, 0x1a, 0x15),
        Stroke::new(1.0, Color32::from_rgb(0x25, 0x2c, 0x25)),
        StrokeKind::Inside,
    );

    // 滑块：t=1 在左（TCP）、t=0 在右（UDP），沿用 egui 自带的缓动。
    let t = ui.ctx().animate_bool(resp.id, tab == ConnTab::Tcp);
    let tcp_x = rect.left() + 2.0;
    let udp_x = rect.left() + half;
    let thumb_x = udp_x + (tcp_x - udp_x) * t;
    let thumb = Rect::from_min_size(pos2(thumb_x, rect.top() + 2.0), vec2(half - 2.0, h - 4.0));
    p.rect(
        thumb,
        CornerRadius::same(3),
        Color32::from_rgb(0x26, 0x33, 0x29),
        Stroke::new(1.0, Color32::from_rgb(0x8f, 0xc9, 0x9b).gamma_multiply(0.45)),
        StrokeKind::Inside,
    );

    // 两个标签 + 命中检测
    let items = [
        (ConnTab::Tcp, format!("TCP {tcp_n}")),
        (ConnTab::Udp, format!("UDP {udp_n}")),
    ];
    let hover_pos = resp.hover_pos();
    for (i, (tab_i, label)) in items.iter().enumerate() {
        let seg_rect = Rect::from_min_size(
            pos2(rect.left() + i as f32 * half, rect.top()),
            vec2(half, h),
        );
        let hovered = hover_pos.is_some_and(|hp| seg_rect.contains(hp));
        let fg = if *tab_i == tab {
            Color32::from_rgb(0xd5, 0xec, 0xda)
        } else if hovered {
            theme::TEXT
        } else {
            Color32::from_rgb(0x73, 0x7d, 0x73)
        };
        let font = FontId::monospace(10.5);
        let g = p.layout_no_wrap(label.clone(), font.clone(), fg);
        p.galley(seg_rect.center() - vec2(g.size().x / 2.0, g.size().y / 2.0), g, fg);
    }
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    if resp.clicked() {
        if let Some(pos) = resp.interact_pointer_pos() {
            return Some(if pos.x < rect.center().x {
                ConnTab::Tcp
            } else {
                ConnTab::Udp
            });
        }
    }
    None
}

/// 终端头部的方向灯按钮：一盏小灯 + 「↑ 上行 / ↓ 下行」。点亮方向是满色、熄灭是灰；
/// 灯闪不闪看这个方向最近有没有数据。
fn term_dir_button(ui: &mut Ui, dir: Dir, on: bool, color: Color32, blink: f32, w: f32) -> bool {
    let h = 24.0;
    let (rect, resp) = ui.allocate_exact_size(vec2(w, h), Sense::click());
    let p = ui.painter();

    let (fg, bg, border) = if on {
        match dir {
            Dir::Up => (
                TERM_UP,
                TERM_UP.gamma_multiply(0.12),
                TERM_UP.gamma_multiply(0.48),
            ),
            Dir::Down => (
                TERM_DOWN,
                TERM_DOWN.gamma_multiply(0.10),
                TERM_DOWN.gamma_multiply(0.42),
            ),
        }
    } else {
        (
            Color32::from_rgb(0x73, 0x7d, 0x73),
            Color32::from_rgb(0x15, 0x1a, 0x15),
            Color32::from_rgb(0x25, 0x2c, 0x25),
        )
    };
    p.rect(
        rect,
        CornerRadius::same(4),
        bg,
        Stroke::new(1.0, border),
        StrokeKind::Inside,
    );

    let label = match dir {
        Dir::Up => "↑ 上行",
        Dir::Down => "↓ 下行",
    };
    let font = FontId::monospace(10.5);
    let g = p.layout_no_wrap(label.to_owned(), font.clone(), fg);
    let led_r = 2.5;
    // 灯 + 4px 缝 + 文字整体居中。
    let content_w = led_r * 2.0 + 4.0 + g.size().x;
    let lc = pos2(rect.center().x - content_w / 2.0 + led_r, rect.center().y);
    // 方向开着才有灯；有没有数据决定它此刻多亮。
    let lamp = if on { lamp_color(color, blink) } else { LAMP_OFF };
    if blink > 0.02 {
        p.circle_filled(lc, led_r + 2.6 * blink, color.gamma_multiply(0.14 * blink));
        p.circle_filled(lc, led_r + 1.6 * blink, color.gamma_multiply(0.28 * blink));
    }
    p.circle_filled(lc, led_r + 1.0 * blink, lamp);
    p.galley(
        pos2(lc.x + led_r + 4.0, rect.center().y - g.size().y / 2.0),
        g,
        fg,
    );

    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp.on_hover_text(match dir {
        Dir::Up => "切换显示上行",
        Dir::Down => "切换显示下行",
    })
    .clicked()
}

/// 表格此刻实际显示的行：先过筛子，再按当前排序方式排。
/// 键盘导航和表格绘制共用这一份，两处顺序不会再分叉
/// （踩过：点了表头改名序，按 ↓ 却按采集端的顺序跳）。
fn visible_apps<'a>(
    apps: &'a [AppNet],
    q: &str,
    only_active: bool,
    owner: OwnerFilter,
    only_sensitive: bool,
    by: SortBy,
    frozen: &HashMap<String, f64>,
) -> Vec<&'a AppNet> {
    let mut list: Vec<&AppNet> = apps
        .iter()
        .filter(|a| {
            matches_filter(a, q, only_active, owner) && (!only_sensitive || has_sensitive_port(a))
        })
        .collect();
    sort_apps(&mut list, by, frozen);
    list
}

fn has_sensitive_port(a: &AppNet) -> bool {
    a.listen_ports
        .iter()
        .any(|p| crate::risk::high_risk_label(*p).is_some())
}

/// 按当前排序方式整理可见行。
/// Flow 不动——采集端已经按累计流量排好，那是稳定的默认顺序。
fn sort_apps(list: &mut [&AppNet], by: SortBy, frozen: &HashMap<String, f64>) {
    match by {
        SortBy::Flow => {}
        SortBy::Name => list.sort_by_key(|a| a.name.to_lowercase()),
        // 用点表头那一刻冻下来的值排序，不用实时 bps：实时值每秒都在变，
        // 行序跟着跳，用户点按钮时会点到已经移位的那一行。
        // 点之后才出现的应用不在冻结表里，退回它自己的实时值（只影响新行插在哪）。
        SortBy::Rate => list.sort_by(|a, b| {
            let va = frozen.get(&a.key).copied().unwrap_or_else(|| a.bps());
            let vb = frozen.get(&b.key).copied().unwrap_or_else(|| b.bps());
            vb.total_cmp(&va)
        }),
    }
}

/// 一行是否通过筛选。q 已转小写；空 q 表示不按关键词筛。
fn matches_filter(a: &AppNet, q: &str, only_active: bool, owner: OwnerFilter) -> bool {
    if only_active && a.bps() < 1.0 {
        return false;
    }
    if !owner.matches(a) {
        return false;
    }
    if q.is_empty() {
        return true;
    }
    a.name.to_lowercase().contains(q)
        || a.vendor.to_lowercase().contains(q)
        || a.user.to_lowercase().contains(q)
}

/// 顶栏的小筛选开关。选中态用亮底，跟普通按钮区分得开。
/// 单选 chip：一组里永远有一个选中，点击只切换、不会取消。
fn sensor_card(ui: &mut Ui, kind: crate::model::SensorKind, snap: &Snapshot, now: u64) {
    use crate::model::SensorKind;
    let entries: Vec<_> = snap.sensors.iter().filter(|s| s.kind == kind).collect();
    let any_active = entries.iter().any(|s| s.active);
    Frame::NONE
        .fill(theme::DOCK)
        .stroke(Stroke::new(1.0, theme::SEP))
        .inner_margin(Margin::same(12))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(RichText::new(kind.label()).size(13.0).color(theme::TEXT));
                ui.add_space(6.0);
                let (badge, color) = if any_active {
                    ("使用中", theme::DANGER)
                } else if entries.is_empty() {
                    ("无记录", theme::FAINT)
                } else {
                    ("最近使用", theme::FAINT)
                };
                ui.label(RichText::new(badge).size(10.0).color(color));
                if kind == SensorKind::Location {
                    ui.label(
                        RichText::new("可能是 Wi-Fi/IP 定位，不一定是 GPS")
                            .size(10.0)
                            .color(theme::FAINT),
                    );
                }
            });
            if entries.is_empty() {
                ui.add_space(4.0);
                ui.label(
                    RichText::new("没有检测到应用使用记录")
                        .size(11.0)
                        .color(theme::FAINT),
                );
                return;
            }
            ui.add_space(4.0);
            for u in entries.iter().take(12) {
                ui.horizontal(|ui| {
                    let dot = if u.active {
                        theme::DANGER
                    } else {
                        theme::FAINT
                    };
                    ui.label(RichText::new("●").size(8.0).color(dot));
                    ui.label(
                        RichText::new(if u.app_name.is_empty() {
                            "未知应用"
                        } else {
                            &u.app_name
                        })
                        .size(12.0)
                        .color(theme::TEXT),
                    );
                    if !u.publisher.is_empty() {
                        ui.label(RichText::new(&u.publisher).size(10.0).color(theme::FAINT));
                    }
                    if let Some(pid) = u.pid {
                        ui.label(
                            RichText::new(format!("PID {pid}"))
                                .size(10.0)
                                .color(theme::FAINT),
                        );
                    }
                    if !u.user.is_empty() {
                        ui.label(RichText::new(&u.user).size(10.0).color(theme::FAINT));
                    }
                    let text = if u.active {
                        format!("持续 {}", fmt_duration(now.saturating_sub(u.started_at)))
                    } else if let Some(stop) = u.stopped_at {
                        let dur = stop.saturating_sub(u.started_at);
                        format!(
                            "{}前 · 持续 {}",
                            fmt_duration(now.saturating_sub(stop)),
                            fmt_duration(dur)
                        )
                    } else {
                        format!("{}前", fmt_duration(now.saturating_sub(u.started_at)))
                    };
                    ui.label(RichText::new(text).size(10.0).color(if u.active {
                        theme::WARN
                    } else {
                        theme::FAINT
                    }));
                });
                if !u.exe.is_empty() {
                    ui.add_space(1.0);
                    ui.label(
                        RichText::new(fit_text(&u.exe, ui.available_width(), 10.0))
                            .size(10.0)
                            .color(theme::FAINT),
                    );
                }
                ui.add_space(4.0);
            }
        });
}

fn accelerometer_card(ui: &mut Ui, snap: &Snapshot) {
    use crate::model::SensorKind;
    let dev = snap
        .sensor_devices
        .iter()
        .find(|d| d.kind == SensorKind::Accelerometer);
    Frame::NONE
        .fill(theme::DOCK)
        .stroke(Stroke::new(1.0, theme::SEP))
        .inner_margin(Margin::same(12))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(SensorKind::Accelerometer.label())
                        .size(13.0)
                        .color(theme::TEXT),
                );
                ui.add_space(6.0);
                let (txt, color) = match dev {
                    Some(d) if d.present => (d.name.clone(), theme::OK),
                    Some(_) => ("未检测到设备".to_string(), theme::FAINT),
                    None => ("未检测到设备".to_string(), theme::FAINT),
                };
                ui.label(RichText::new(txt).size(10.0).color(color));
                ui.label(
                    RichText::new("用户态只显示设备是否可用，不按应用归因")
                        .size(10.0)
                        .color(theme::FAINT),
                );
            });
        });
}

fn sensor_history_card(ui: &mut Ui, snap: &Snapshot, now: u64) {
    Frame::NONE
        .fill(theme::DOCK)
        .stroke(Stroke::new(1.0, theme::SEP))
        .inner_margin(Margin::same(12))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(RichText::new("历史记录").size(13.0).color(theme::TEXT));
                ui.label(
                    RichText::new("服务账本里最近 50 条会话（只记录起止状态变化）")
                        .size(10.0)
                        .color(theme::FAINT),
                );
            });
            if snap.sensor_history.is_empty() {
                ui.add_space(4.0);
                ui.label(RichText::new("暂无历史记录").size(11.0).color(theme::FAINT));
                return;
            }
            ui.add_space(4.0);
            for u in snap.sensor_history.iter().take(20) {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(u.kind.label())
                            .size(10.5)
                            .color(theme::ACCENT),
                    );
                    ui.label(
                        RichText::new(if u.app_name.is_empty() {
                            "未知应用"
                        } else {
                            &u.app_name
                        })
                        .size(11.0)
                        .color(theme::TEXT),
                    );
                    if let Some(pid) = u.pid {
                        ui.label(
                            RichText::new(format!("PID {pid}"))
                                .size(10.0)
                                .color(theme::FAINT),
                        );
                    }
                    let when = if u.active {
                        format!(
                            "{}前开始 · 使用中 {}",
                            fmt_duration(now.saturating_sub(u.started_at)),
                            fmt_duration(now.saturating_sub(u.started_at))
                        )
                    } else if let Some(stop) = u.stopped_at {
                        format!(
                            "{}前开始 · 持续 {}",
                            fmt_duration(now.saturating_sub(u.started_at)),
                            fmt_duration(stop.saturating_sub(u.started_at))
                        )
                    } else {
                        format!("{}前开始", fmt_duration(now.saturating_sub(u.started_at)))
                    };
                    ui.label(RichText::new(when).size(10.0).color(theme::FAINT));
                });
            }
        });
}

/// 详情卡里的小开关（Demo 的 .mini-switch）：26×14，绿轨 + 白钮。
#[allow(dead_code)]
fn toggle_switch(ui: &mut Ui, on: &mut bool) -> bool {
    let (rect, resp) = ui.allocate_exact_size(vec2(26.0, 14.0), Sense::click());
    let t = ui.ctx().animate_bool(resp.id, *on);
    let track = if *on {
        Color32::from_rgb(0x6d, 0xa3, 0x7a)
    } else {
        Color32::from_rgb(0x4c, 0x53, 0x4c)
    };
    let p = ui.painter();
    p.rect_filled(rect, CornerRadius::same(7), track);
    let knob_r = 5.0;
    let x = rect.left() + 7.0 + t * 12.0;
    p.circle_filled(
        pos2(x, rect.center().y),
        knob_r,
        Color32::from_rgb(0xee, 0xf2, 0xee),
    );
    resp.widget_info(|| {
        egui::WidgetInfo::selected(egui::WidgetType::Checkbox, true, *on, "开关")
    });
    if resp.clicked() {
        *on = !*on;
        true
    } else {
        false
    }
}

#[allow(dead_code)]
fn folder_icon_button(ui: &mut Ui) -> bool {
    let (rect, resp) = ui.allocate_exact_size(vec2(32.0, 24.0), Sense::click());
    let resp = resp.on_hover_text("选择取证保存目录");
    let p = ui.painter();
    let bg = if resp.hovered() {
        theme::ROW_HOVER
    } else {
        theme::FIELD
    };
    p.rect_filled(rect, CornerRadius::same(3), bg);
    p.rect_stroke(
        rect,
        CornerRadius::same(3),
        Stroke::new(1.0, theme::FIELD_BORDER),
        StrokeKind::Inside,
    );
    let color = if resp.hovered() {
        theme::TEXT
    } else {
        theme::DIM
    };
    let r = rect.shrink(7.0);
    // 文件夹小图标：上方标签页 + 下方主体
    let tab = Rect::from_min_size(
        pos2(r.left() + 1.0, r.top() + 1.0),
        vec2(r.width() * 0.42, r.height() * 0.26),
    );
    p.rect_filled(tab, CornerRadius::same(1), color);
    let body = Rect::from_min_size(
        pos2(r.left() + 1.0, r.top() + r.height() * 0.28),
        vec2(r.width() - 2.0, r.height() * 0.62),
    );
    p.rect_stroke(
        body,
        CornerRadius::same(2),
        Stroke::new(1.4, color),
        StrokeKind::Inside,
    );
    resp.clicked()
}

fn fmt_duration(secs: u64) -> String {
    if secs < 60 {
        format!("{secs} 秒")
    } else if secs < 3600 {
        format!("{} 分 {} 秒", secs / 60, secs % 60)
    } else {
        format!("{} 小时 {} 分", secs / 3600, (secs % 3600) / 60)
    }
}

/// 标题栏导航页签（Demo 的 .navtab）：28px 高，active 灰绿底 + 边框，可选红底计数胶囊。
fn navtab(ui: &mut Ui, label: &str, active: bool, badge: Option<&str>) -> bool {
    let font = FontId::proportional(12.0);
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_owned(), font.clone(), theme::TEXT);
    let badge_w = 18.0_f32;
    let pad = 14.0;
    let inner_gap = 6.0;
    let w = galley.size().x + if badge.is_some() { inner_gap + badge_w } else { 0.0 } + 2.0 * pad;
    let h = 28.0;
    let (rect, resp) = ui.allocate_exact_size(vec2(w, h), Sense::click());
    let p = ui.painter();
    if active {
        p.rect_filled(rect, CornerRadius::same(4), Color32::from_rgb(0x48, 0x4e, 0x48));
        p.rect_stroke(
            rect,
            CornerRadius::same(4),
            Stroke::new(1.0, Color32::from_rgb(0x5b, 0x62, 0x5b)),
            StrokeKind::Inside,
        );
    } else if resp.hovered() {
        p.rect_filled(rect, CornerRadius::same(4), Color32::from_rgb(0x41, 0x46, 0x41));
    }
    let fg = if active || resp.hovered() { theme::TEXT } else { theme::DIM };
    p.galley(
        pos2(rect.left() + pad, rect.center().y - galley.size().y / 2.0),
        galley,
        fg,
    );
    if let Some(b) = badge {
        let bx = rect.right() - pad - badge_w;
        let badge_rect = Rect::from_min_size(pos2(bx, rect.center().y - 8.0), vec2(badge_w, 16.0));
        p.rect_filled(badge_rect, CornerRadius::same(8), theme::DANGER);
        p.text(
            badge_rect.center(),
            Align2::CENTER_CENTER,
            b,
            FontId::monospace(11.0),
            Color32::from_rgb(0x1e, 0x11, 0x11),
        );
    }
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp.widget_info(|| {
        egui::WidgetInfo::selected(egui::WidgetType::SelectableLabel, true, active, label)
    });
    resp.clicked()
}

/// 标题栏的「哨兵模式」按钮（Demo 的 .sentinel-btn）：方块+圆点图标 + 文字。
fn sentinel_button(ui: &mut Ui) -> bool {
    let (rect, resp) = ui.allocate_exact_size(vec2(88.0, 28.0), Sense::click());
    let p = ui.painter();
    let hovered = resp.hovered();
    let (bg, border, fg) = if hovered {
        (
            Color32::from_rgb(0x37, 0x47, 0x37),
            Color32::from_rgb(0x7f, 0xa8, 0x8c),
            Color32::from_rgb(0xdd, 0xff, 0xe2),
        )
    } else {
        (
            Color32::from_rgb(0x2f, 0x3b, 0x2f),
            Color32::from_rgb(0x52, 0x64, 0x52),
            Color32::from_rgb(0xb9, 0xdf, 0xbf),
        )
    };
    p.rect_filled(rect, CornerRadius::same(4), bg);
    p.rect_stroke(rect, CornerRadius::same(4), Stroke::new(1.0, border), StrokeKind::Inside);
    // 图标：圆角方块外框 + 中心实心圆（Demo 的 SVG）
    let c = pos2(rect.left() + 11.0, rect.center().y);
    p.rect_stroke(
        Rect::from_center_size(c, vec2(12.0, 12.0)),
        CornerRadius::same(2),
        Stroke::new(1.2, fg),
        StrokeKind::Inside,
    );
    p.circle_filled(c, 2.5, fg);
    p.text(
        pos2(rect.left() + 20.0, rect.center().y),
        Align2::LEFT_CENTER,
        "哨兵模式",
        FontId::proportional(11.5),
        fg,
    );
    if hovered {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp.on_hover_text("进入哨兵模式（不占任务栏，托盘保留入口）")
        .clicked()
}

/// 工具栏的账户筛选分段控件（Demo 的 .seg）：暗底容器里几个等宽按钮，返回被点下标。
fn seg_group(ui: &mut Ui, options: &[(&str, bool)]) -> Option<usize> {
    let mut clicked = None;
    Frame::NONE
        .fill(Color32::from_rgb(0x2b, 0x2e, 0x2b))
        .stroke(Stroke::new(1.0, theme::SEP))
        .corner_radius(CornerRadius::same(4))
        .inner_margin(Margin::same(2))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                for (i, (label, active)) in options.iter().enumerate() {
                    let (fg, fill) = if *active {
                        (theme::TEXT, Color32::from_rgb(0x4d, 0x53, 0x4d))
                    } else {
                        (theme::DIM, Color32::TRANSPARENT)
                    };
                    let resp = ui.add(
                        Button::new(RichText::new(*label).size(12.0).color(fg))
                            .fill(fill)
                            .corner_radius(CornerRadius::same(3))
                            .min_size(vec2(0.0, 24.0)),
                    );
                    resp.widget_info(|| {
                        egui::WidgetInfo::selected(
                            egui::WidgetType::SelectableLabel,
                            true,
                            *active,
                            *label,
                        )
                    });
                    if resp.clicked() {
                        clicked = Some(i);
                    }
                }
            });
        });
    clicked
}

/// 详情卡里的上行限速档位（Demo 的 .limit-chip）。
fn limit_chip(ui: &mut Ui, label: &str, active: bool) -> bool {
    let (fg, fill, border) = if active {
        (
            Color32::from_rgb(0xd9, 0xec, 0xdc),
            Color32::from_rgb(0x8f, 0xc9, 0x9b).gamma_multiply(0.16),
            Color32::from_rgb(0x7f, 0xa8, 0x8c),
        )
    } else {
        (theme::FAINT, Color32::from_rgb(0x23, 0x27, 0x23), theme::SEP)
    };
    let resp = ui.add(
        Button::new(RichText::new(label).monospace().size(10.5).color(fg))
            .fill(fill)
            .stroke(Stroke::new(1.0, border))
            .corner_radius(CornerRadius::same(4))
            .min_size(vec2(0.0, 23.0)),
    );
    resp.clicked()
}

fn filter_chip(ui: &mut Ui, label: &str, on: &mut bool) {
    filter_chip_hint(ui, label, on, None);
}

/// 工具栏的筛选 chip（Demo 的 .chip）：26px 高、灰底 + 细边，active 提亮 + 蓝边。
fn filter_chip_hint(ui: &mut Ui, label: &str, on: &mut bool, hint: Option<&str>) {
    let (fg, fill, border) = if *on {
        (theme::TEXT, Color32::from_rgb(0x4d, 0x53, 0x4d), theme::ACCENT)
    } else {
        (theme::DIM, theme::FIELD, theme::SEP)
    };
    let resp = ui.add(
        Button::new(RichText::new(label).size(12.0).color(fg))
            .fill(fill)
            .stroke(Stroke::new(1.0, border))
            .corner_radius(CornerRadius::same(4))
            .min_size(vec2(0.0, 26.0)),
    );
    // 筛选按钮也要让读屏知道「已选中」，不能只靠底色。
    resp.widget_info(|| {
        egui::WidgetInfo::selected(egui::WidgetType::SelectableLabel, true, *on, label)
    });
    let resp = match hint {
        Some(h) => resp.on_hover_text(h),
        None => resp,
    };
    if resp.clicked() {
        *on = !*on;
    }
}

/// 页签按钮：选中态用暗绿底 + 荧光绿字，未选中压成灰。返回是否被点。
#[allow(dead_code)]
fn tab_button(ui: &mut Ui, name: &str, n: usize, active: bool, w: f32) -> bool {
    let (fg, fill) = if active {
        (MATRIX, MATRIX_TAB_ON)
    } else {
        (theme::FAINT, Color32::from_rgb(0x1e, 0x1e, 0x1e))
    };
    ui.add(
        Button::new(
            RichText::new(format!("{name} {n}"))
                .monospace()
                .size(10.5)
                .color(fg),
        )
        .fill(fill)
        .min_size(vec2(w, 18.0)),
    )
    .on_hover_text("点击切换 tcp / udp")
    .clicked()
}

/// tcp / udp 合成一个按钮之后，点一下换一边。
#[allow(dead_code)]
fn next_tab(t: ConnTab) -> ConnTab {
    match t {
        ConnTab::Tcp => ConnTab::Udp,
        ConnTab::Udp => ConnTab::Tcp,
    }
}

/// 一条连接的四个字段：本地端口、对端（域名或 IP）、远端端口、状态中文标签。
/// 截断交给绘制层按像素做（对端列是弹性宽度），这里只负责把字段拆开。
fn conn_parts(c: &Conn) -> (String, String, String, String) {
    let port = if c.local_port == 0 {
        "*".to_string()
    } else {
        c.local_port.to_string()
    };
    let (ip, rport) = split_peer(&c.peer);
    // 域名拿到了就显示域名：对人和 agent 来说，IP 都不是「在跟谁说话」。
    let peer = if c.domain.is_empty() { ip } else { c.domain.clone() };
    (port, peer, rport, state_label(&c.state).to_string())
}

/// `1.2.3.4:443` → (`1.2.3.4`, `443`)；`[::1]:443` → (`::1`, `443`)；没冒号整段算地址。
fn split_peer(peer: &str) -> (String, String) {
    if let Some(rest) = peer.strip_prefix('[') {
        if let Some(i) = rest.find("]:") {
            return (rest[..i].to_string(), rest[i + 2..].to_string());
        }
    }
    match peer.rfind(':') {
        Some(i) => (peer[..i].to_string(), peer[i + 1..].to_string()),
        None => (peer.to_string(), String::new()),
    }
}

/// 连接状态 → 中文标签。终端里中文比 3 字符缩写（EST/CLO）好读，
/// 状态列也放得下（最长的「关闭等待」四字）。
fn state_label(state: &str) -> &str {
    match state {
        "LISTEN" => "监听",
        "SYN-SENT" | "SYN-RECV" => "连接中",
        "ESTAB" => "已连接",
        "FIN-WAIT-1" | "FIN-WAIT-2" | "CLOSE-WAIT" => "关闭等待",
        "TIME-WAIT" => "等待",
        "CLOSING" | "LAST-ACK" => "关闭中",
        "CLOSED" | "DELETE-TCB" => "已关闭",
        "UNCONN" => "未连接",
        other => other,
    }
}

/// 按方向开关取出这条连接用于排序的键：合计 / 上行 / 下行。
fn conn_metric(c: &Conn, dirs: ConnDirs) -> f64 {
    if dirs.up && dirs.down {
        c.up_bps + c.down_bps
    } else if dirs.up {
        c.up_bps
    } else {
        c.down_bps
    }
}

/// 详情卡里的端口：多于 4 个就折叠，否则一串逗号会把整行撑爆。
fn ports_detail(ports: &[u16]) -> String {
    if ports.is_empty() {
        return "—".to_string();
    }
    let head: Vec<String> = ports.iter().take(4).map(|p| p.to_string()).collect();
    if ports.len() <= 4 {
        head.join(", ")
    } else {
        format!("{} 等 {} 个", head.join(", "), ports.len())
    }
}

/// 包数的短格式：1234 → `1.2k`，免得顶栏被一串数字撑开。
#[allow(dead_code)]
fn compact_num(n: u64) -> String {
    if n < 1000 {
        n.to_string()
    } else if n < 1_000_000 {
        format!("{:.1}k", n as f64 / 1000.0)
    } else {
        format!("{:.1}M", n as f64 / 1_000_000.0)
    }
}

/// 连接行行高：Demo 的 .term-body 是 10px/1.8 行高（≈18px），跟它对齐。
const CONN_ROW_H: f32 = 18.0;
/// 窗口很矮时终端至少给 4 行，避免内容区塌没。
const MIN_TERM_BODY_H: f32 = CONN_ROW_H * 4.0;

// 连接行的列布局。本地端口列定宽，右三列（状态→远端端口→对端）锚定右缘，
// 对端列吃剩余宽度。绘制与测试共用同一组数。
/// 本地端口列宽：放得下 5 位端口 + 右对齐的箭头。
const PA_W: f32 = 54.0;
/// 远端端口列宽。
const RPORT_W: f32 = 46.0;
/// 状态列宽：放得下「关闭等待」四字。
const STATE_W: f32 = 70.0;
/// 列间距。
const TERM_GAP: f32 = 4.0;

/// 画一行连接：`端口 -> 对端 -> 远端端口  状态`。分栏对齐 Demo 的 term-row。
///
/// 行色跟这条连接自己的方向走：上行多就是红、下行多就是绿、都没动就是灰。
/// 一行行的颜色即读得出「谁在上传、谁在下载」，不再靠行尾的速率数字。
fn conn_row(ui: &mut Ui, c: &Conn) {
    let total = ui.available_width();
    // 右三列锚定右缘：状态（70）→ 远端端口（46）→ 对端（弹性），最左是本地端口（54）。
    let state_x = total - STATE_W;
    let rport_x = state_x - TERM_GAP - RPORT_W;
    let peer_x = PA_W + TERM_GAP;
    let peer_w = (rport_x - TERM_GAP - peer_x).max(0.0);

    let (rect, _) = ui.allocate_exact_size(vec2(total, CONN_ROW_H), Sense::hover());
    let p = ui.painter();
    let cy = rect.center().y;
    let x = rect.left();

    let (port, peer, rport, state) = conn_parts(c);
    // 行色跟着这条连接自己的上下行走向：都没动就退回中性灰。
    let main = if c.up_bps + c.down_bps < 1.0 {
        theme::DIM
    } else if c.up_bps > c.down_bps {
        TERM_UP
    } else {
        TERM_DOWN
    };

    let mono = FontId::monospace(10.0);
    // 箭头两个 ASCII 字符的宽，对端截断时要给它让位。
    let arrow_w = 2.0 * char_w('-', 10.0);
    p.text(pos2(x, cy), Align2::LEFT_CENTER, port, mono.clone(), main);
    p.text(
        pos2(x + PA_W, cy),
        Align2::RIGHT_CENTER,
        "->",
        mono.clone(),
        theme::FAINT,
    );
    p.text(
        pos2(x + peer_x, cy),
        Align2::LEFT_CENTER,
        fit_text(&peer, (peer_w - arrow_w).max(0.0), 10.5),
        mono.clone(),
        main,
    );
    p.text(
        pos2(x + rport_x - TERM_GAP, cy),
        Align2::RIGHT_CENTER,
        "->",
        mono.clone(),
        theme::FAINT,
    );
    p.text(pos2(x + rport_x, cy), Align2::LEFT_CENTER, rport, mono.clone(), main);
    p.text(pos2(x + state_x, cy), Align2::LEFT_CENTER, state, mono, MATRIX_DIM);
}

fn kv_sep(ui: &mut Ui) {
    ui.add_space(7.0);
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
    ui.painter().rect_filled(rect, 0.0, theme::SEP);
    ui.add_space(7.0);
}

fn kv(ui: &mut Ui, key: &str, value: &str) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 10.0;
        // 标签列固定 78px、值左对齐（Demo 的 .kv grid：78px 1fr）
        let (lrect, _) = ui.allocate_exact_size(vec2(78.0, 16.0), Sense::hover());
        ui.painter().text(
            lrect.left_center(),
            Align2::LEFT_CENTER,
            key,
            FontId::proportional(11.0),
            theme::FAINT,
        );
        // 长路径必须截断，完整值放悬停提示里。
        ui.add(egui::Label::new(RichText::new(value).size(11.0).color(theme::DIM)).truncate())
            .on_hover_text(value);
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::AppNet;

    fn snapshot(privileged: bool) -> Snapshot {
        Snapshot {
            ts: 1,
            privileged,
            apps: vec![
                AppNet {
                    key: "k1".into(),
                    name: "curl".into(),
                    vendor: "curl 项目".into(),
                    uid: 1000,
                    user: "skynet".into(),
                    mine: true,
                    conns: 1,
                    up_bps: 100.0,
                    down_bps: 200.0,
                    ..Default::default()
                },
                AppNet {
                    key: "k2".into(),
                    name: "sshd".into(),
                    vendor: "OpenSSH".into(),
                    uid: 0,
                    user: "SKYNET\\skynet".into(),
                    mine: false,
                    conns: 1,
                    ..Default::default()
                },
            ],
            error: None,
            security_level: crate::model::SecurityLevel::Medium,
            blocked_pkts: 0,
            blocked_bytes: 0,
            high_risk_guard: true,
            rule_count: 0,
            notice: None,
            sensors: Vec::new(),
            sensor_devices: Vec::new(),
            sensor_history: Vec::new(),
            consent: None,
            evidence_active: false,
            evidence_label: String::new(),
            evidence_target: String::new(),
            evidence_session_dir: String::new(),
            privacy_rules: Vec::new(),
        }
    }

    fn frame(ctx: &egui::Context, s: &mut Sentinel, events: Vec<egui::Event>) {
        let mut raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1180.0, 720.0))),
            ..Default::default()
        };
        raw.events = events;
        let mut out = ctx.run_ui(raw, |ui| s.draw(ui));
        // 测试里没人上传贴图，不清掉会在 Drop 时断言 panic
        out.textures_delta.clear();
    }

    /// 列表只负责选：点一行就选中它，不再有开关按钮。
    /// 换 logo 踩到的坑：不透明的 PNG 会被存成 RGB，而加载代码原来硬假设 RGBA，
    /// `from_rgba_unmultiplied` 当场 panic，界面起不来。两种都要能解。
    #[test]
    fn decode_icon_accepts_rgb_and_rgba_png() {
        let make = |color: png::ColorType, channels: usize| {
            let mut out = Vec::new();
            {
                let mut enc = png::Encoder::new(&mut out, 8, 8);
                enc.set_color(color);
                enc.set_depth(png::BitDepth::Eight);
                let mut w = enc.write_header().unwrap();
                w.write_image_data(&vec![0x40u8; 8 * 8 * channels]).unwrap();
            }
            out
        };

        let rgb = decode_icon(&make(png::ColorType::Rgb, 3)).expect("RGB PNG 必须能解");
        assert_eq!(rgb.size, [8, 8]);
        let rgba = decode_icon(&make(png::ColorType::Rgba, 4)).expect("RGBA PNG 必须能解");
        assert_eq!(rgba.size, [8, 8]);

        // 内置的那张也要能解（防止真图标坏了却没人发现）
        assert!(decode_icon(include_bytes!("../assets/icon-64.png")).is_some());

        // 垃圾数据只能返回 None，绝不能 panic
        assert!(decode_icon(b"not a png").is_none());
    }

    /// 真实图标提取（Windows）：系统自带的 explorer.exe 一定有图标，
    /// 提取出来的图不能是空的、也不能全透明。
    #[cfg(windows)]
    #[test]
    fn extract_exe_icon_returns_pixels_for_real_exe() {
        let img = extract_exe_icon("C:\\Windows\\explorer.exe")
            .expect("explorer.exe 应该能提取出图标");
        let [w, h] = img.size;
        assert!(w > 0 && h > 0, "图标尺寸异常 {w}x{h}");
        let opaque = img.pixels.iter().any(|p| p.a() > 0);
        assert!(opaque, "图标全透明，遮罩合并可能错了");

        // 不存在的路径返回 None，且不 panic
        assert!(extract_exe_icon("C:\\does\\not\\exist\\no-such.exe").is_none());
    }

    #[test]
    fn clicking_a_row_selects_it() {
        let ctx = egui::Context::default();
        let mut s = Sentinel::for_test(snapshot(false));
        frame(&ctx, &mut s, vec![]);
        // 第二行的中心：标题栏 42 + 工具栏 54 + 总览 114 + 间距 6 + 表头 31 + 行高 38 * 1.5。
        // 这几段高度都是写死的常量，改布局时必须同步改这里。
        let pos = pos2(300.0, 42.0 + 54.0 + ROW_H * 3.0 + 6.0 + 31.0 + ROW_H * 1.5);
        let btn = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        frame(&ctx, &mut s, vec![egui::Event::PointerMoved(pos)]);
        frame(&ctx, &mut s, vec![btn(true)]);
        frame(&ctx, &mut s, vec![btn(false)]);
        assert_eq!(s.selected.as_deref(), Some("k2"), "点第二行应该选中 k2");
    }

    /// 连接行的列不许互相压盖：这是「详情卡错位」的直接判据。
    /// 本地端口列定宽，右三列锚定右缘，对端列吃剩余宽度。
    #[test]
    #[allow(clippy::assertions_on_constants)]
    fn conn_row_columns_do_not_overlap() {
        // 模拟终端最窄的情形：详情卡内容宽度只有 260px。
        let total = 260.0_f32;
        let state_x = total - STATE_W;
        let rport_x = state_x - TERM_GAP - RPORT_W;
        let peer_x = PA_W + TERM_GAP;
        let peer_w = rport_x - TERM_GAP - peer_x;
        // 对端列仍有正宽度可用
        assert!(peer_w > 40.0, "对端列太窄 {peer_w}");

        // 再长的对端（含 IPv6 与域名两种极端），截断后也必须落进对端列宽
        let arrow_w = 2.0 * char_w('-', 10.5);
        for peer in [
            "218.11.15.33",
            "2409:8c00:8401:abcd:ffff::1",
            "slardar-bd.feishu.cn.queniukw.com",
        ] {
            let out = fit_text(peer, peer_w - arrow_w, 10.5);
            let w: f32 = out.chars().map(|c| char_w(c, 10.5)).sum();
            assert!(w <= peer_w - arrow_w, "{peer} 截断成 {out} 后仍超宽 {w}");
        }

        // 最长的状态（关闭等待 = 4 字）也必须收进状态列
        let w: f32 = state_label("CLOSE-WAIT")
            .chars()
            .map(|c| char_w(c, 10.5))
            .sum();
        assert!(w <= STATE_W, "状态「关闭等待」超宽 {w} > {STATE_W}");
    }

    #[test]
    fn conn_parts_split_fields() {
        let a = Conn {
            local_port: 80,
            peer: "1.2.3.4:443".into(),
            state: "ESTAB".into(),
            ..Default::default()
        };
        let b = Conn {
            local_port: 45678,
            peer: "2408:8207:1234:5678:abcd:ef01:2345:6789:443".into(),
            state: "CLOSE-WAIT".into(),
            ..Default::default()
        };
        let (pa, peer_a, rpa, sa) = conn_parts(&a);
        let (pb, peer_b, rpb, sb) = conn_parts(&b);
        assert_eq!(pa, "80");
        assert_eq!(pb, "45678");
        // 对端 IP 与远端端口拆开：IPv4 / IPv6 都按最后一个冒号切
        assert_eq!(peer_a, "1.2.3.4");
        assert_eq!(rpa, "443");
        assert_eq!(peer_b, "2408:8207:1234:5678:abcd:ef01:2345:6789");
        assert_eq!(rpb, "443");
        // 状态转中文标签
        assert_eq!(sa, "已连接");
        assert_eq!(sb, "关闭等待");
    }

    #[test]
    fn split_peer_handles_ipv4_ipv6_and_brackets() {
        assert_eq!(split_peer("1.2.3.4:443"), ("1.2.3.4".into(), "443".into()));
        assert_eq!(split_peer("[::1]:443"), ("::1".into(), "443".into()));
        assert_eq!(
            split_peer("2409:8c00::1:443"),
            ("2409:8c00::1".into(), "443".into())
        );
        assert_eq!(split_peer("0.0.0.0:*"), ("0.0.0.0".into(), "*".into()));
        assert_eq!(split_peer("no-port"), ("no-port".into(), "".into()));
    }

    /// 有域名就对端列显示域名，没有才显示 IP；远端端口始终从 peer 拆出来。
    #[test]
    fn conn_row_prefers_domain_over_ip() {
        let mut c = Conn {
            proto: "tcp".into(),
            local_port: 51000,
            peer: "20.205.243.168:443".into(),
            state: "ESTAB".into(),
            domain: "api.github.com".into(),
            ..Default::default()
        };
        let (port, peer, rport, state) = conn_parts(&c);
        assert_eq!(port, "51000");
        assert_eq!(peer, "api.github.com", "有域名就不该再显示 IP");
        assert_eq!(rport, "443", "远端端口照常从 peer 拆出");
        assert_eq!(state, "已连接");

        // 没有域名就退回 IP
        c.domain.clear();
        let (_, peer, _, _) = conn_parts(&c);
        assert_eq!(peer, "20.205.243.168");
    }

    /// 回归：QA 旋钮不能长期劫持选中项。
    /// 曾经的 bug——pinned 每帧把 selected 按回同一个应用，用户点谁都在下一帧跳回去。
    #[test]
    fn pinned_lets_go_after_one_frame() {
        let snap = snapshot(false); // k1=curl, k2=sshd
        let mut s = Sentinel::for_test(snap.clone());
        s.pinned = Some("sshd".into());
        s.sync_selection();
        assert_eq!(s.selected.as_deref(), Some("k2"), "第一次应当认 pinned");
        assert!(s.pinned.is_none(), "认过之后必须清空，否则会一直劫持");

        // 用户改成点 k1
        s.selected = Some("k1".into());
        s.user_picked = true;
        s.sync_selection();
        assert_eq!(s.selected.as_deref(), Some("k1"), "用户的选择不能被翻回去");
    }

    /// 没有 pinned 时默认跟第一行；用户点过之后就不再自动跟。
    #[test]
    fn selection_follows_first_row_only_until_user_picks() {
        let snap = snapshot(false);
        let mut s = Sentinel::for_test(snap.clone());
        s.sync_selection();
        assert_eq!(s.selected.as_deref(), Some("k1"));

        s.selected = Some("k2".into());
        s.user_picked = true;
        s.sync_selection();
        assert_eq!(s.selected.as_deref(), Some("k2"));
    }

    /// 关进程必须点两次：第一次只上膛，3 秒内再点才开火；换个应用或超时都要重新上膛。
    #[test]
    fn kill_needs_two_clicks_and_expires() {
        let now = std::time::Instant::now();
        // 从没点过 → 上膛
        match kill_step(None, "k1", now) {
            KillStep::Arm(until) => assert!(until > now + std::time::Duration::from_secs(2)),
            KillStep::Fire => panic!("第一次点不该开火"),
        }
        // 已上膛且未过期 → 开火
        let armed = ("k1".to_string(), now + std::time::Duration::from_secs(2));
        assert_eq!(kill_step(Some(&armed), "k1", now), KillStep::Fire);
        // 已过期 → 重新上膛
        let expired = ("k1".to_string(), now - std::time::Duration::from_millis(1));
        assert!(matches!(
            kill_step(Some(&expired), "k1", now),
            KillStep::Arm(_)
        ));
        // 上膛的是别的应用 → 不能替它开火
        assert!(matches!(
            kill_step(Some(&armed), "k2", now),
            KillStep::Arm(_)
        ));
    }

    /// 关窗口的行为。这条判错了就是「关了窗口再也找不到」或者「想常驻却退出了」。
    ///
    /// 三种情况：
    ///   有托盘            → 收进托盘
    ///   没托盘但有浮窗    → 也只收起（浮窗就是「还在跑」的证据，不能骗人）
    ///   都没              → 只能真退出（否则没办法把窗口叫回来）
    #[test]
    fn close_hides_when_tray_or_mini_mode_exists() {
        let mut app = Sentinel::for_test(Snapshot::default());
        app.tray = None;
        // 无托盘、大窗形态：没有任何常驻入口 → 只能退出
        assert_eq!(
            app.close_action(),
            CloseAction::Exit,
            "既没托盘也不是火柴盒，关掉就再也叫不回来了"
        );

        // 火柴盒形态：关窗只收起（实际走的是"回大窗"那条分支）
        app.mini_mode = true;
        assert_eq!(
            app.close_action(),
            CloseAction::Hide,
            "小窗还在时不能把整个防护关掉"
        );
        app.mini_mode = false;

        // 有托盘（大窗形态也一样收进去）
        let (_tx, rx) = std::sync::mpsc::channel();
        app.tray = Some(crate::tray::Tray::for_test(rx));
        assert_eq!(app.close_action(), CloseAction::Hide, "有托盘时应收进去");

        // 托盘菜单点了退出
        app.quitting = true;
        assert_eq!(app.close_action(), CloseAction::Exit, "主动退出时不能拦");
    }

    /// 灯的脉冲：点亮瞬间最亮，之后指数衰减，过完 BLINK_MS 必须归零。
    /// 不归零的话灯会常亮，而且刷新率会一直挂在 60fps。
    #[test]
    fn blink_decays_like_an_led_pulse() {
        let now = std::time::Instant::now();
        assert_eq!(blink_level(None, now), 0.0, "没动过就完全不亮");
        assert_eq!(blink_level(Some(now), now), 1.0, "点亮那一刻是满亮");

        let half = now - std::time::Duration::from_millis((BLINK_MS / 2.0) as u64);
        let v = blink_level(Some(half), now);
        assert!(v > 0.1 && v < 0.35, "半程应衰减到一成多，实际 {v}");

        let done = now - std::time::Duration::from_millis(BLINK_MS as u64);
        assert_eq!(blink_level(Some(done), now), 0.0, "脉冲过完必须归零");
        // 时钟回拨（未来时刻）不能算出负值或大于 1
        let future = now + std::time::Duration::from_millis(10);
        assert!((0.0..=1.0).contains(&blink_level(Some(future), now)));
    }

    /// 灯不亮时必须是深灰（熄灭），亮起时才是方向色（浅蓝 / 浅绿）。
    #[test]
    fn lamp_is_dark_when_off_and_direction_colored_when_lit() {
        // 熄灭：两盏都一个样，不表达方向
        assert_eq!(lamp_color(theme::ACCENT, 0.0), LAMP_OFF);
        assert_eq!(lamp_color(theme::OK, 0.0), LAMP_OFF);
        assert!(LAMP_OFF.r() < 0x60, "熄灭要够暗：{LAMP_OFF:?}");

        // 亮起：上行仍偏蓝、下行仍偏绿，而且比熄灭亮得多
        let blue = lamp_color(theme::ACCENT, 1.0);
        let green = lamp_color(theme::OK, 1.0);
        assert!(
            blue.b() > blue.r() && blue.b() > blue.g(),
            "上行是浅蓝：{blue:?}"
        );
        assert!(
            green.g() > green.r() && green.g() > green.b(),
            "下行是浅绿：{green:?}"
        );
        let lum = |c: Color32| c.r() as u32 + c.g() as u32 + c.b() as u32;
        assert!(
            lum(blue) > lum(LAMP_OFF) * 2,
            "亮起要明显更亮：{blue:?} vs {LAMP_OFF:?}"
        );

        // 中间档要在「熄灭」与「亮起」之间单调过渡，不能跳
        let mid = lamp_color(theme::ACCENT, 0.5);
        assert!(mid.r() > LAMP_OFF.r() && mid.r() < blue.r(), "{mid:?}");
    }

    /// 灯跟着 terminal 窗体里的记录走：那个方向真有字节才闪；
    /// 页签切走或详情卡关掉（没有窗体）都不该闪。
    #[test]
    fn blink_follows_terminal_rows() {
        let mut snap = snapshot(false);
        snap.apps[0].conn_list = vec![Conn {
            proto: "tcp".into(),
            local_port: 51000,
            peer: "20.205.243.168:443".into(),
            state: "ESTAB".into(),
            down_bps: 900.0,
            ..Default::default()
        }];

        let mut s = Sentinel::for_test(snap.clone());
        s.selected = Some("k1".into());
        s.detail_open = true;
        s.update_blink();
        assert!(s.down_blink.is_some(), "有下行数据 → 下行灯要闪");
        assert!(s.up_blink.is_none(), "上行没动 → 不该跟着闪");

        let mut s2 = Sentinel::for_test(snap.clone());
        s2.selected = Some("k1".into());
        s2.detail_open = true;
        s2.conn_tab = ConnTab::Udp; // 那条记录是 tcp，不在当前窗体里
        s2.update_blink();
        assert!(s2.down_blink.is_none(), "窗体里没有这条记录，灯不该闪");

        let mut s3 = Sentinel::for_test(snap);
        s3.selected = Some("k1".into());
        s3.detail_open = false;
        s3.update_blink();
        assert!(
            s3.down_blink.is_none() && s3.up_blink.is_none(),
            "没有窗体就没有记录更新"
        );
    }

    /// 电源符的弧：两端都在上半平面，且真的绕过底部——缺口朝上，竖线才像插进开关。
    #[test]
    fn power_arc_leaves_the_gap_on_top() {
        let pts = arc_points(pos2(0.0, 0.0), 6.0, -60.0, 240.0, 24);
        assert_eq!(pts.len(), 25);
        let first = pts.first().unwrap();
        let last = pts.last().unwrap();
        assert!(first.y < -4.0 && first.x > 2.0, "起点在右上：{first:?}");
        assert!(last.y < -4.0 && last.x < -2.0, "终点在左上：{last:?}");
        assert!(
            pts.iter().any(|p| p.y > 5.0),
            "弧必须绕过下半圈，否则缺口跑到下面去了"
        );
        // 每个点都要落在圆上（6px 半径）
        for p in &pts {
            assert!((p.x * p.x + p.y * p.y - 36.0).abs() < 0.6, "{p:?} 不在圆上");
        }
    }

    /// 顶栏包数短格式
    #[test]
    fn compact_num_formats() {
        assert_eq!(compact_num(0), "0");
        assert_eq!(compact_num(999), "999");
        assert_eq!(compact_num(1234), "1.2k");
        assert_eq!(compact_num(1_500_000), "1.5M");
    }

    /// 端口多了要折叠，否则详情卡那一行被逗号撑爆。
    #[test]
    fn ports_detail_folds_long_lists() {
        assert_eq!(ports_detail(&[]), "—");
        assert_eq!(ports_detail(&[80]), "80");
        assert_eq!(ports_detail(&[1, 2, 3, 4]), "1, 2, 3, 4");
        assert_eq!(ports_detail(&[1, 2, 3, 4, 5]), "1, 2, 3, 4 等 5 个");
    }

    /// 点表头切换排序：名字升序 / 带宽降序，两种排法结果必须不同。
    #[test]
    fn sorting_by_name_and_rate_differ() {
        use crate::model::AppNet;
        // 名字靠前的那个反而慢，这样两种排法一定不同
        let a = AppNet {
            name: "curl".into(),
            down_bps: 900.0,
            ..Default::default()
        };
        let b = AppNet {
            name: "Apache".into(),
            down_bps: 10.0,
            ..Default::default()
        };

        let mut by_name = vec![&a, &b];
        sort_apps(&mut by_name, SortBy::Name, &HashMap::new());
        assert_eq!(by_name[0].name, "Apache", "按名字排应大小写不敏感地升序");

        let mut by_rate = vec![&a, &b];
        sort_apps(&mut by_rate, SortBy::Rate, &HashMap::new());
        assert_eq!(by_rate[0].name, "curl", "按带宽排应降序");

        // Flow 不动采集端给的顺序
        let mut by_flow = vec![&a, &b];
        sort_apps(&mut by_flow, SortBy::Flow, &HashMap::new());
        assert_eq!(by_flow[0].name, "curl");
    }

    /// 列宽按「字宽」算：中文按字号宽（约 2 倍拉丁宽），截断用 ASCII `..`。
    /// 回归：旧实现按 size×0.62 数*字符*，154px 的列会放过 20 个中文字
    /// （实际画出来 240px），直接压到「厂商」列上。
    #[test]
    fn text_fits_the_column_for_cjk_and_ascii() {
        let w = 154.0; // 应用名列可用宽（固定的测试口径）
        let size = 12.0;
        let width = |s: &str| s.chars().map(|c| char_w(c, size)).sum::<f32>();

        assert_eq!(fit_text("curl", w, size), "curl", "放得下就原样返回");

        // 长中文名必须被截到列内，且以 ASCII 收尾
        let shown = fit_text("微信开发者工具后台常驻进程", w, size);
        assert!(
            width(&shown) <= w,
            "{shown:?} 占 {}px，列只有 {w}px",
            width(&shown)
        );
        assert!(shown.ends_with(".."), "必须用 ASCII 的 .. 收尾：{shown:?}");
        assert!(!shown.is_ascii(), "不该把中文整段吞掉：{shown:?}");
        assert!(shown.starts_with("微信"), "开头要留得下：{shown:?}");

        // 纯 ASCII 长串同样受约束
        let shown = fit_text("very-long-binary-name-for-a-daemon", w, size);
        assert!(width(&shown) <= w && shown.ends_with(".."), "{shown:?}");

        // 中英混排
        let shown = fit_text("腾讯会议 wemeetapp 后台常驻", w, size);
        assert!(width(&shown) <= w, "{shown:?} 占 {}px", width(&shown));
    }

    /// 带宽排序必须用点表头那一刻的值：数字照样实时变，行序不能变。
    /// 回归：旧实现按实时 bps 排，每秒重排，点击会落到已经移位的行上。
    #[test]
    fn rate_sort_order_is_frozen_at_click_time() {
        let mk = |key: &str, down: f64| AppNet {
            key: key.into(),
            name: key.into(),
            down_bps: down,
            ..Default::default()
        };
        // 点表头那一刻：a 最快，被冻下来
        let mut frozen = HashMap::new();
        frozen.insert("a".to_string(), 900.0);
        frozen.insert("b".to_string(), 10.0);

        // 下一帧速率反过来了
        let a = mk("a", 5.0);
        let b = mk("b", 9000.0);

        let mut list = vec![&a, &b];
        sort_apps(&mut list, SortBy::Rate, &frozen);
        assert_eq!(list[0].key, "a", "冻结后行序不该跟着实时速率翻转");

        // 没有冻结表（还没点过表头）时才按实时值排
        let mut live = vec![&a, &b];
        sort_apps(&mut live, SortBy::Rate, &HashMap::new());
        assert_eq!(live[0].key, "b");
    }

    /// 键盘 ↓ 走表格实际显示的顺序，不是采集端给的顺序。
    /// 回归：改名序后 zebra 是最后一行，↓ 却按采集端顺序跳到了 alpha。
    #[test]
    fn keyboard_navigation_follows_visible_order() {
        let mk = |key: &str, name: &str| AppNet {
            key: key.into(),
            name: name.into(),
            vendor: "x".into(),
            user: "skynet".into(),
            mine: true,
            conns: 1,
            ..Default::default()
        };
        // 采集端顺序（Flow）：zebra, alpha, mike
        let snap = Snapshot {
            ts: 1,
            privileged: false,
            apps: vec![mk("k1", "zebra"), mk("k2", "alpha"), mk("k3", "mike")],
            ..Default::default()
        };
        let ctx = egui::Context::default();
        let mut s = Sentinel::for_test(snap);
        s.sort_by = SortBy::Name; // 视觉顺序：alpha(k2), mike(k3), zebra(k1)
        s.selected = Some("k1".into());
        s.user_picked = true;
        frame(&ctx, &mut s, vec![]);

        let ev = egui::Event::Key {
            key: egui::Key::ArrowDown,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Default::default(),
        };
        frame(&ctx, &mut s, vec![ev]);
        assert_eq!(
            s.selected.as_deref(),
            Some("k1"),
            "zebra 已是可见的最后一行，↓ 不该跳到采集端的下一行"
        );
    }

    /// 回归：选中的行被搜索筛掉后按回车，不能去拦那个看不见的应用。
    #[test]
    fn enter_does_not_act_on_filtered_out_row() {
        let ctx = egui::Context::default();
        let mut s = Sentinel::for_test(snapshot(false));
        frame(&ctx, &mut s, vec![]);
        // 选中 k1（curl），然后把搜索词设成只匹配 sshd
        s.selected = Some("k1".into());
        s.user_picked = true;
        s.query = "sshd".into();
        let ev = egui::Event::Key {
            key: egui::Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Default::default(),
        };
        frame(&ctx, &mut s, vec![ev]);
        let (msg, _) = s.notice.clone().expect("应给出「已被筛掉」的提示");
        assert!(msg.contains("筛掉"), "提示内容不对：{msg}");
    }

    /// 筛选：关键词打名字/厂商/用户三处，两个开关各管一档。
    #[test]
    fn filter_matches_name_vendor_and_user() {
        use crate::model::AppNet;
        let mut a = AppNet {
            name: "WeChat".into(),
            vendor: "腾讯".into(),
            user: "skynet".into(),
            mine: true,
            ..Default::default()
        };
        assert!(matches_filter(&a, "", false, OwnerFilter::All));
        assert!(
            matches_filter(&a, "wechat", false, OwnerFilter::All),
            "名字应大小写不敏感"
        );
        assert!(
            matches_filter(&a, "腾讯", false, OwnerFilter::All),
            "厂商也要能搜"
        );
        assert!(
            matches_filter(&a, "skynet", false, OwnerFilter::All),
            "用户也要能搜"
        );
        assert!(!matches_filter(&a, "飞书", false, OwnerFilter::All));

        // 没有流量时被「有流量」筛掉
        assert!(!matches_filter(&a, "", true, OwnerFilter::All));
        a.down_bps = 100.0;
        assert!(matches_filter(&a, "", true, OwnerFilter::All));

        // 当前用户 = 用户；非系统进程 = 应用
        assert!(matches_filter(&a, "", false, OwnerFilter::User));
        // 应用 = 非系统账户；当前用户的应用也算应用。
        assert!(matches_filter(&a, "", false, OwnerFilter::App));
        a.mine = false;
        assert!(!matches_filter(&a, "", false, OwnerFilter::User));
        assert!(matches_filter(&a, "", false, OwnerFilter::App));
        a.user = "SYSTEM".into();
        assert!(matches_filter(&a, "", false, OwnerFilter::System));
        assert!(!matches_filter(&a, "", false, OwnerFilter::App));
    }

    /// 方向开关决定排序：两盏都亮按合计、只亮上行按上行、只亮下行按下行。
    #[test]
    fn conn_dirs_change_sort_order() {
        let mk = |port: u16, up: f64, down: f64| Conn {
            proto: "tcp".into(),
            local_port: port,
            peer: "1.2.3.4:443".into(),
            state: "ESTAB".into(),
            up_bps: up,
            down_bps: down,
            ..Default::default()
        };
        // a 上传猛、下载少；b 反过来；c 两个都平平
        let a = mk(1000, 900.0, 10.0);
        let b = mk(2000, 10.0, 900.0);
        let c = mk(3000, 400.0, 400.0);

        // 只亮上行：a 在前
        let up_only = ConnDirs { up: true, down: false };
        let mut v = [a.clone(), b.clone(), c.clone()];
        v.sort_by(|x, y| conn_metric(y, up_only).total_cmp(&conn_metric(x, up_only)));
        assert_eq!(v[0].local_port, 1000, "只看上行时上传猛的在前");

        // 只亮下行：b 在前
        let down_only = ConnDirs { up: false, down: true };
        let mut v = [a, b, c];
        v.sort_by(|x, y| conn_metric(y, down_only).total_cmp(&conn_metric(x, down_only)));
        assert_eq!(v[0].local_port, 2000, "只看下行时下载猛的在前");

        // 默认两盏都亮
        assert!(ConnDirs::default().up && ConnDirs::default().down, "默认上行下行都亮");
    }

    /// 至少保留一个方向：把最后一边也关掉要被拒绝。
    #[test]
    fn conn_dirs_keep_at_least_one() {
        let both = ConnDirs::default();
        assert_eq!(
            both.toggle(Dir::Up),
            Some(ConnDirs { up: false, down: true })
        );
        assert_eq!(
            both.toggle(Dir::Down),
            Some(ConnDirs { up: true, down: false })
        );
        let up_only = ConnDirs { up: true, down: false };
        assert_eq!(up_only.toggle(Dir::Up), None, "最后一边不能关");
    }

    /// 连接区默认看 tcp；合并成一个按钮之后，点一下换一边。
    #[test]
    fn conn_tab_defaults_to_tcp_and_toggles() {
        assert_eq!(ConnTab::default(), ConnTab::Tcp);
        assert_eq!(next_tab(ConnTab::Tcp), ConnTab::Udp);
        assert_eq!(next_tab(ConnTab::Udp), ConnTab::Tcp);
        assert_eq!(
            next_tab(next_tab(ConnTab::Tcp)),
            ConnTab::Tcp,
            "两下要回到原处"
        );
    }

    /// 总览波形取的是全机合计，不是某一个应用。
    #[test]
    fn total_wave_sums_every_app() {
        let snap = snapshot(false); // k1: up 100 / down 200, k2: 全 0
        let mut s = Sentinel::for_test(snap.clone());
        s.push_waves(&snap);
        assert_eq!(s.total.up.last(), Some(&100.0));
        assert_eq!(s.total.down.last(), Some(&200.0));
        // 单个应用的波形也要各存一份
        assert!(s.waves.contains_key("k1"));
        assert!(s.waves.contains_key("k2"));
    }

    /// 读数块只占右端一窄条，不能把波形挤没。
    #[test]
    fn rate_block_leaves_room_for_the_chart() {
        let narrow = 980.0 - 300.0 - 20.0; // 最小窗口 − 详情面板 − 边距
        assert!(
            RATE_BLOCK_W + 120.0 < narrow,
            "读数块 {RATE_BLOCK_W}px 挤掉太多波形（可用 {narrow}px）"
        );
    }

    /// 单位有 B/s、KB/s、MB/s 三种宽度，都必须在固定列里放得下。
    #[test]
    fn every_unit_fits_the_fixed_column() {
        for u in ["B/s", "KB/s", "MB/s", "GB/s"] {
            let w = u.chars().count() as f32 * 6.3; // 10.5px 等宽约 6.3px/字符
            assert!(
                w <= SLOT_UNIT - 2.0,
                "单位 {u} 宽 {w}px，固定列只有 {SLOT_UNIT}px"
            );
        }
    }

    /// 最长的一行（标签 + 数字 + 单位）必须塞进块宽，否则会压到波形上。
    #[test]
    fn longest_rate_line_fits_the_block() {
        let label = 21.0; // 「↑ ₚ」按两字宽保守估
        let number = 6.0 * 6.3; // "999.99" 六位，10.5px 等宽约 6.3px/字符
        let need = label + number + SLOT_UNIT;
        assert!(
            need <= RATE_BLOCK_W,
            "最长一行要 {need}px，块宽只有 {RATE_BLOCK_W}px"
        );
        let (v, u) = human_rate(999_990_000.0);
        assert_eq!((v.as_str(), u), ("999.99", "MB/s"));
    }

    /// 多端口只显示第一个 + 计数，不能出现「5672 25…」这种看起来像端口 25 的东西。
    #[test]
    fn ports_text_folds_the_rest() {
        use crate::model::AppNet;
        let mut a = AppNet::default();
        assert_eq!(ports_text(&a), "—");
        a.listen_ports = vec![5672];
        assert_eq!(ports_text(&a), "5672");
        a.listen_ports = vec![5672, 25672, 1883];
        assert_eq!(ports_text(&a), "5672 +2");
    }

    /// 波形窗口只留 60 点，推满之后不会无限长。
    #[test]
    fn wave_window_is_capped() {
        let mut w = Wave::default();
        for i in 0..(WAVE_LEN + 25) {
            push_point(&mut w, i as f64, 0.0);
        }
        assert_eq!(w.up.len(), WAVE_LEN);
        assert_eq!(w.down.len(), WAVE_LEN);
        // 留下的是最新的点
        assert_eq!(w.up.last(), Some(&((WAVE_LEN + 24) as f64)));
    }

    /// UDP 的对端是 0.0.0.0:* 这种未连接形态，端口和状态都要正常成形。
    #[test]
    fn udp_conn_parts_render() {
        let c = Conn {
            proto: "udp".into(),
            local_port: 5353,
            peer: "0.0.0.0:*".into(),
            state: "UNCONN".into(),
            ..Default::default()
        };
        let (port, peer, rport, state) = conn_parts(&c);
        assert_eq!(port, "5353");
        assert_eq!(peer, "0.0.0.0");
        assert_eq!(rport, "*");
        assert_eq!(state, "未连接");
    }

    /// 回车与点按钮走同一条路：选中项按回车也要给同样的反馈。
    #[test]
    fn enter_key_triggers_same_path_as_click() {
        let ctx = egui::Context::default();
        let mut s = Sentinel::for_test(snapshot(false));
        frame(&ctx, &mut s, vec![]);
        s.selected = Some("k1".into());
        let ev = egui::Event::Key {
            key: egui::Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Default::default(),
        };
        frame(&ctx, &mut s, vec![ev]);
        let (msg, _) = s.notice.clone().expect("回车也该有提示");
        assert!(msg.contains("授权"), "提示内容不对：{msg}");
    }

    #[test]
    fn user_domain_is_stripped_in_the_table() {
        assert_eq!(short_user("DOMAIN\\alice"), "alice");
        assert_eq!(short_user("alice"), "alice");
        assert_eq!(short_user(""), "");
    }
}
