//! 界面：联网进程的实时表 + 每个应用的心电波形 + 拦截开关。
//!
//! 排版纪律（跟机库一致）：所有列定宽、数字右对齐、等宽字体。数值从 9 B/s 涨到
//! 900 MB/s 时列不能动——否则整张表每秒都在抖，看着累还容易点错。

use crate::i18n::tr;
use crate::icons::{extract_exe_icon, load_app_icon};
use crate::model::{human_bytes, human_rate, AppNet, Cmd, Conn, Snapshot};
use crate::theme;
use egui::{
    pos2, vec2, Align, Align2, Button, Color32, CornerRadius, FontId, Frame, Layout, Margin, Rect,
    RichText, Sense, Stroke, StrokeKind, Ui,
};
use std::collections::HashMap;
use std::fs::File;
use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::{Duration, Instant};

use crate::platform::placement::Placement;
mod widgets;
mod term;
mod sensors_ui;
mod rule_ui;

use self::sensors_ui::*;
use self::rule_ui::{intent_switch, kill_switch, rule_actions, rule_status, RuleAction};
use self::term::*;
use self::widgets::*;

/// 波形点数 = 120。服务每秒发两帧，所以仍然是一分钟满格。
const WAVE_LEN: usize = 120;

/// 表格行高。
const ROW_H: f32 = 38.0;
/// 详情卡上半区最大高度：分割线锚在这里，切换应用/页签时下面的 terminal 不上下窜。
/// 上半区下面留给分隔线、页签和 terminal（分隔 ~19 + 终端 ~198）。
/// 滚动区吃掉除这块外的全部高度，terminal 才贴底、不悬浮。
const DETAIL_BOTTOM_RESERVED: f32 = 227.0;

/// 灯熄灭时的颜色：深灰。不亮的时候它就只是一个小圆点，不参与表达方向。
const LAMP_OFF: Color32 = theme::LAMP_OFF;

/// 方向灯的脉冲宽度（毫秒）。数据每秒来一次，所以节奏就是「一秒一滴」；
/// 亮得短（约三分之一秒）才像二极管，亮满一秒就变成常亮指示灯了。
const BLINK_MS: f32 = 380.0;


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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Feed {
    Demo,
    Connecting,
    Disconnected,
    ReadOnly,
    Live,
}

pub struct Sentinel {
    helper: Option<Helper>,
    feed: Feed,
    snap: Snapshot,
    /// 发给服务的拦截意图，仅覆盖开关显示；快照始终由服务写入。
    pending_rules: HashMap<String, bool>,
    /// 最后一次采样时刻；断线保留快照，但不当作实时数据。
    sampled_at: Option<Instant>,
    /// 当前主视图：网络页 / 传感器页
    view: ViewKind,
    /// 每应用的上行/长连接界面偏好（Demo 对齐：允许上传、上行限速、长连接开关）
    priv_ui: HashMap<String, PrivUi>,
    last_prompt_id: Option<u64>,
    waves: HashMap<String, Wave>,
    selected: Option<String>,
    link_error: Option<String>,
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
    terminal_history: TerminalHistory,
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
    placement: Placement,
    /// 上一帧按下了拖动，这一帧发 StartDrag。
    /// 为什么要隔一帧：egui-winit 处理 `StartDrag` 时有 `window.has_focus()` 前提，
    /// 而图钉（置顶）打开后窗口往往不在焦点上；先发 `Focus`，下一帧它才真的开始拖。
    mini_drag_pending: bool,
    /// DWM 边框/圆角当前是否已经是火柴盒样式；只在进出火柴盒时改一次。
    mini_chrome_applied: bool,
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
    fn connect(ctx: &egui::Context) -> Result<Self, String> {
        let ctx = ctx.clone();
        let link = crate::client::connect(move || ctx.request_repaint())?;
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
        let (helper, feed, link_error) = if demo {
            (None, Feed::Demo, None)
        } else {
            match Helper::connect(&cc.egui_ctx) {
                Ok(h) => (Some(h), Feed::Connecting, None),
                Err(e) => (None, Feed::Disconnected, Some(e)),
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
            feed,
            snap,
            pending_rules: HashMap::new(),
            sampled_at: demo.then(Instant::now),
            terminal_history: TerminalHistory::default(),
            view: start_view,
            priv_ui: HashMap::new(),
            last_prompt_id: None,
            waves: HashMap::new(),
            selected: None,
            link_error,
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
            mini_mode: false,
            big_size: None,
            big_outer: None,
            mini_pinned: true,
            placement: Placement::default(),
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
        let mut terminal_history = TerminalHistory::default();
        terminal_history.observe(&snap);
        Self {
            terminal_history,
            helper: None,
            feed: Feed::Disconnected,
            snap,
            pending_rules: HashMap::new(),
            sampled_at: None,
            view: ViewKind::Network,
            priv_ui: HashMap::new(),
            last_prompt_id: None,
            waves: HashMap::new(),
            selected: None,
            link_error: None,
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
            // 测试基线：不是火柴盒形态（大窗）。关窗行为的断言只看这个字段。
            mini_mode: false,
            big_size: None,
            big_outer: None,
            mini_pinned: true,
            placement: Placement::default(),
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
        // 最忙那个只看真在传的（≥1 B/s），否则 30 个应用里会挑出个 0.4 B/s 的当tr("最忙", "Busiest")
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
            sampled_at: match self.feed {
                Feed::Live | Feed::ReadOnly | Feed::Demo => self.sampled_at,
                Feed::Connecting | Feed::Disconnected => None,
            },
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
        self.placement.enter(ctx.zoom_factor());
        self.big_outer = outer;
        self.big_size = ctx.input(|i| i.viewport().inner_rect.map(|r| r.size()));
        self.mini_mode = true;
        eprintln!("{}", crate::tfmt!("收进火柴盒：缩到 {}x{}，原外框 {:?}", "Collapse to matchbox: resize to {}x{}, outer rect {:?}", crate::mini::W,
            crate::mini::H,
            outer.map(|r| (r.min.x, r.min.y, r.width(), r.height()))));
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
        if self.mini_pinned {
            ctx.send_viewport_cmd(egui::ViewportCommand::WindowLevel(
                egui::WindowLevel::AlwaysOnTop,
            ));
        }
        // 尺寸命令会触发重绘，但显式叫醒一次更稳：浮窗第一帧就自续 120ms 动画。
        ctx.request_repaint();
    }

    /// 从火柴盒弹回大窗。
    fn leave_mini(&mut self, ctx: &egui::Context) {
        if !self.mini_mode {
            return;
        }
        self.mini_mode = false;
        let size = self.big_size.unwrap_or(egui::vec2(1180.0, 720.0));
        eprintln!("{}", crate::tfmt!("弹回大窗：窗口还原到 {}x{}", "Expand: restore window to {}x{}", size.x, size.y));
        ctx.send_viewport_cmd(egui::ViewportCommand::MaxInnerSize(egui::vec2(
            10000.0, 10000.0,
        )));
        ctx.send_viewport_cmd(egui::ViewportCommand::MinInnerSize(egui::vec2(
            980.0, 520.0,
        )));
        ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(size));
        // 弹回原位：小窗贴着右下角，不同时挪回去会变成「大窗出现在右下角」
        if let (None, Some(r)) = (self.placement.leave(), self.big_outer) {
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
        egui::CentralPanel::no_frame()
            // 火柴盒不要外框：整块就是内容，深色底直接贴到窗口边。
            .frame(Frame::NONE.fill(crate::mini::MINI_BG))
            .show(ui, |ui| {
                let full = ui.max_rect();
                let rect = crate::mini::content_rect(full);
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
                // 想挪位置先点图钉解开。这样tr("钉住", "Pin")就有了明确的物理含义，
                // 而不是一个只管层级、拖一下就跑掉的开关。
                // 未钉住时的拖动交给窗口系统（xdg_toplevel.move / _NET_WM_MOVERESIZE）。
                //
                // 自己搬窗口不行：窗口一移动，指针相对窗口的位置马上变了，egui 认为指针已经
                // 离开控件、drag 当场中断——表现就是「拖不动」或者「动一下就撒手」。
                // StartDrag 由窗口系统 grab 指针，没有这个问题；唯一的前提是窗口要有焦点，
                // 所以先发 Focus，下一帧再发 StartDrag（见 draw_mini 开头）。
                if drag.drag_started() && self.mini_pinned {
                    eprintln!("{}", crate::tfmt!("钉子钉着，拖动被禁用（先点右上角图钉解开）", "Pinned: dragging disabled (click the pin at top-right to release)"));
                }
                if drag.drag_started() && !self.mini_pinned {
                    eprintln!("{}", crate::tfmt!("拖动开始", "Drag start"));
                    ui.ctx().send_viewport_cmd(egui::ViewportCommand::Focus);
                    drag_pending = true;
                }
                if drag.drag_stopped() {
                    eprintln!("{}", crate::tfmt!("拖动结束，窗口位置 {:?}", "Drag end, window pos {:?}", ui.ctx().input(|i| i.viewport().outer_rect).map(|r| r.min)));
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
                    eprintln!("{}", crate::tfmt!("火柴盒：点了右上角的展开图标", "Matchbox: expand icon clicked"));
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
                    eprintln!("{}", crate::tfmt!("火柴盒：置顶{}", "Matchbox: always-on-top {}", if self.mini_pinned { tr("开", "on") } else { tr("关", "off") }));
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
                    eprintln!("{}", crate::tfmt!("火柴盒：按了 Esc", "Matchbox: Esc pressed"));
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
                let (status, tone) = match self.feed {
                    Feed::Demo => (tr("演示", "Demo"), theme::DIM),
                    Feed::Connecting if self.sampled_at.is_some() => (tr("连接中 · 旧数据", "Connecting · Stale"), theme::WARN),
                    Feed::Connecting => (tr("连接中", "Connecting"), theme::WARN),
                    Feed::Disconnected if self.sampled_at.is_some() => (tr("断线 · 旧数据", "Offline · Stale"), theme::DANGER),
                    Feed::Disconnected => (tr("未连接", "Offline"), theme::DANGER),
                    Feed::ReadOnly => (tr("只读", "Read-only"), theme::WARN),
                    Feed::Live => ("LIVE", crate::mini::FOOT_COLOR),
                };
                crate::mini::paint_footer(ui.painter(), rect, status, tone, data.wave_up.len());
            });
        if drag_pending {
            self.mini_drag_pending = true;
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
        self.placement.finish();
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
                    // 主窗收起时没有数据事件就不会重绘；显式叫醒，别让浮窗停在最后一帧。
                    ctx.request_repaint();
                }
                TrayCmd::Quit => self.quit_from_tray(ctx),
            }
        }
    }

    /// 走托盘「退出」的同一串动作：退出测时、抓栈定位都靠这条路径。
    /// 提成方法是为了 QA 旋钮能原样复用，不复制一份逻辑出来。
    fn quit_from_tray(&mut self, ctx: &egui::Context) {
        eprintln!("{}", crate::tfmt!("退出：开始（断开服务连接，再关窗口）", "Exit: begin (disconnect service, then close window)"));
        let t0 = std::time::Instant::now();
        self.quitting = true;
        self.shutdown();
        eprintln!("{}", crate::tfmt!("退出：已通知服务断开，用时 {:?}", "Exit: service disconnect sent, took {:?}", t0.elapsed()));
        crate::tray::shutdown_tray();
        // Windows 的图标挂在 Tray 句柄上，drop 掉它 Shell_NotifyIcon 才会摘图标。
        self.tray = None;
        eprintln!("{}", crate::tfmt!("退出：托盘已处理，用时 {:?}", "Exit: tray handled, took {:?}", t0.elapsed()));
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        eprintln!("{}", crate::tfmt!("退出：已发 Close，用时 {:?}", "Exit: Close sent, took {:?}", t0.elapsed()));
    }

    /// 真退出：断开与服务的连接。服务继续跑，拦截规则保持生效。
    fn shutdown(&mut self) {
        self.quitting = true;
        if let Some(mut h) = self.helper.take() {
            let _ = h.send(&Cmd::Quit);
        }
    }

    fn drive_qa(&mut self, ctx: &egui::Context) {
        let now = Instant::now();
        if self.qa_quit_at.is_some_and(|at| now >= at) {
            self.qa_quit_at = None;
            self.quit_from_tray(ctx);
            return;
        }
        if self.qa_box_at.is_some_and(|at| now >= at) {
            self.qa_box_at = None;
            eprintln!("{}", crate::tfmt!("QA：到点收成火柴盒形态", "QA: auto-collapse to matchbox"));
            self.enter_mini(ctx);
            if std::env::var("FWMON_QA_KEEP").is_err() {
                self.qa_back_at = Some(now + Duration::from_secs(4));
            }
        }
        if self.qa_back_at.is_some_and(|at| now >= at) {
            self.qa_back_at = None;
            eprintln!("{}", crate::tfmt!("QA：到点自动切回大窗", "QA: auto-restore main window"));
            self.leave_mini(ctx);
        }
        if self.qa_hide_at.is_some_and(|at| now >= at) {
            self.qa_hide_at = None;
            self.drop_ui_for_background();
            hide_to_tray(ctx);
            eprintln!("{}", crate::tfmt!("QA: 已收窗口（Wayland 下是最小化）", "QA: window collapsed (minimized on Wayland)"));
        }
        // 截图事件需由可见帧消费；其它 QA 操作在收进托盘后仍能按期执行。
        for at in [self.qa_box_at, self.qa_back_at, self.qa_hide_at, self.qa_quit_at, self.qa_shot_at]
            .into_iter()
            .flatten()
            .filter(|at| *at > now)
        {
            ctx.request_repaint_after(at.saturating_duration_since(now));
        }
    }

    pub fn draw(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        self.expire_blink();
        // 演示模式没有真实快照，就按 1 秒节奏推一次灯，让灯跟着 demo 数据的
        // 连接流量走（跟真实模式同一套 update_blink：有流量的方向才亮）。
        if self.feed == Feed::Demo {
            let now = std::time::Instant::now();
            if self.demo_blink_at.is_none_or(|at| now >= at) {
                self.demo_blink_at = Some(now + Duration::from_secs(1));
                self.update_blink();
            }
        }
        // 演示模式波形滚动：每 400ms 推一帧，模拟真实流量的走带（否则图是死的）。
        if self.feed == Feed::Demo {
            let now = std::time::Instant::now();
            if self.demo_wave_at.is_none_or(|at| now >= at) {
                self.demo_wave_at = Some(now + Duration::from_millis(400));
                self.demo_push_wave();
                self.sampled_at = Some(now);
            }
        }
        // 演示模式终端滚动：每 900ms 给选中应用加一条新连接（封顶 8 条），
        // 模拟 Demo 的 startTermSim，有数据就一直滚、不停滞。
        if self.feed == Feed::Demo {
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
                self.qa_shot_at = None;
                ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(egui::UserData::default()));
            }
        }
        // 演示节拍也供小窗使用；真实快照则由管道读线程叫醒。
        if self.feed == Feed::Demo {
            for at in [self.demo_wave_at, self.demo_blink_at, self.demo_term_at]
                .into_iter()
                .flatten()
            {
                ctx.request_repaint_after(at.saturating_duration_since(Instant::now()));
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
        if self.view == ViewKind::Network && self.detail_open
            && (self.up_blink.is_some() || self.down_blink.is_some())
        {
            ctx.request_repaint_after(Duration::from_millis(50));
        }
    }

    fn pump(&mut self) {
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
                // 服务端每 500ms 推一条新快照，每条都带着新数据（速率/连接/进程都在变），
                // 直接按条处理即可。早前按 `snap.ts != last_snap_ts` 去重，但 ts 是秒级
                // 分辨率，会把 2Hz 的快照活活砍成 1Hz（波形和「新建连接」窗口都少走一半）。
                self.push_waves(&snap);
                self.terminal_history.observe(&snap);
                let live: Vec<String> = snap.apps.iter().map(|a| a.key.clone()).collect();
                // 应用退出后，它的波形/排序冻结值也要清掉，否则长跑几天会攒一堆死 key。
                self.waves.retain(|k, _| live.contains(k));
                self.rate_order.retain(|k, _| live.contains(k));
                got = true;
                // helper 是管理员，它的成功/失败界面看不到，只能靠这条通道回传。
                if let Some(n) = &snap.notice {
                    let color = if n.contains(tr("失败", "failed")) {
                        theme::DANGER
                    } else {
                        theme::OK
                    };
                    self.notice = Some((n.clone(), color));
                }
                // 下一份有效快照不论成功、失败或应用退出，都以服务上报为准。
                self.pending_rules.clear();
                self.snap = snap;
                self.sampled_at = Some(Instant::now());
                self.reconnect_tries = 0;
                self.feed = if self.snap.privileged {
                    Feed::Live
                } else {
                    self.kill_confirm = None;
                    Feed::ReadOnly
                };
            }
        }
        if gone {
            self.disconnect();
        }
        self.sync_selection();
        if let Some(sel) = self.selected.clone() {
            if !self.snap.apps.iter().any(|a| a.key == sel) && !self.waves.contains_key(&sel) {
                self.selected = self.snap.apps.first().map(|a| a.key.clone());
            }
        }
        if got && !gone {
            self.update_blink();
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

    fn disconnect(&mut self) {
        self.helper = None;
        self.feed = Feed::Disconnected;
        self.pending_rules.clear();
        self.queue_reconnect();
        self.kill_confirm = None;
        self.last_prompt_id = None;
        self.up_blink = None;
        self.down_blink = None;
        self.notice = None;
    }

    fn queue_reconnect(&mut self) {
        let secs = (1u64 << self.reconnect_tries.min(5)).min(30);
        self.reconnect_at = Some(Instant::now() + Duration::from_secs(secs));
    }

    /// 只按重连截止时间唤醒一次，不用轮询。
    fn try_reconnect(&mut self, ctx: &egui::Context) {
        if self.quitting {
            return;
        }
        if self.reconnect_at.is_some_and(|at| Instant::now() >= at) {
            self.reconnect_now(ctx);
        }
        if let Some(at) = self.reconnect_at {
            // egui 提前一个预测帧发出 repaint。抵消这一提前量，避免在截止时间前反复醒来。
            let predicted = Duration::try_from_secs_f32(ctx.input(|i| i.predicted_dt)).unwrap_or_default();
            ctx.request_repaint_after(at.saturating_duration_since(Instant::now()) + predicted);
        }
    }

    fn status_label(&self) -> (&'static str, Color32) {
        match (self.feed, self.sampled_at.is_some()) {
            (Feed::Demo, _) => (tr("○ 演示数据", "○ Demo data"), theme::DIM),
            (Feed::Connecting, false) => (tr("○ 连接中", "○ Connecting"), theme::WARN),
            (Feed::Connecting, true) => (tr("○ 连接中 · 旧数据", "○ Connecting · Stale data"), theme::WARN),
            (Feed::Disconnected, false) => (tr("○ 服务未连接", "○ Service offline"), theme::DANGER),
            (Feed::Disconnected, true) => (tr("○ 服务断开 · 旧数据", "○ Disconnected · Stale data"), theme::DANGER),
            (Feed::ReadOnly, _) => (tr("● 已连接 · 只读", "● Connected · Read-only"), theme::WARN),
            (Feed::Live, _) => (tr("● 服务已连接（SYSTEM）", "● Connected (SYSTEM)"), theme::OK),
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
        let up_biased = (t / 900).is_multiple_of(2);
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
                    Some(app) => self.toggle_block(ui.ctx(), app),
                    // 选中的行被搜索筛掉了就别动手：眼睛看不见的东西不该被拦。
                    None => {
                        if self.snap.apps.iter().any(|a| a.key == sel) {
                            self.notice =
                                Some((tr("选中的行已被筛掉，先选中看得见的行", "Selected row was filtered out; select a visible row first").into(), theme::WARN));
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

    fn rule_actions_available(&self) -> bool {
        self.feed == Feed::Live && self.helper.is_some() && !self.quitting
    }

    fn rule_switch_state(&self, app: &AppNet) -> (bool, bool) {
        match self.pending_rules.get(&app.key) {
            Some(&target) => (target, true),
            None => (app.rule_state.as_ref().map_or(app.blocked, |state| state.desired), false),
        }
    }

    fn require_rule_actions(&mut self) -> bool {
        if self.rule_actions_available() {
            return true;
        }
        let reason = match self.feed {
            Feed::Demo => tr("演示数据不能修改规则", "Rules cannot be changed in demo mode"),
            Feed::Connecting => tr("等待服务快照，暂不能操作", "Waiting for the first snapshot"),
            Feed::Disconnected => tr("服务未连接，无法操作", "Service offline; action unavailable"),
            Feed::ReadOnly => tr("服务只读，无法操作", "Read-only service; action unavailable"),
            Feed::Live => tr("暂不能操作", "Action unavailable"),
        };
        self.notice = Some((reason.into(), theme::WARN));
        false
    }

    fn send(&mut self, ctx: &egui::Context, cmd: Cmd) {
        let rule = match &cmd {
            Cmd::Block { key } => Some((key, true)),
            Cmd::Unblock { key } => Some((key, false)),
            _ => None,
        };
        if self.feed == Feed::Demo {
            if let Some((key, target)) = rule {
                if let Some(app) = self.snap.apps.iter_mut().find(|a| &a.key == key) {
                    app.blocked = target;
                    self.snap.rule_count = self.snap.apps.iter().filter(|a| a.blocked).count();
                    self.notice = Some((tr("仅演示：未修改系统规则", "Demo only: system rules unchanged").into(), theme::DIM));
                    ctx.request_discard("demo rule switch");
                    ctx.request_repaint();
                }
                return;
            }
        }
        if !self.require_rule_actions() { return; }
        // 只操作最新快照中的应用；确认期间不重复下发或反向覆盖。
        if rule.is_some_and(|(key, _)| {
            self.pending_rules.contains_key(key) || !self.snap.apps.iter().any(|app| &app.key == key)
        }) {
            return;
        }
        let Some(h) = self.helper.as_mut() else { return };
        match h.send(&cmd) {
            Ok(()) => {
                if let Some((key, target)) = rule {
                    self.pending_rules.insert(key.clone(), target);
                    self.notice = None;
                    // 详情开关在动作处理前已经画过；用同一帧的后续 pass 绘出确认态。
                    ctx.request_discard("rule switch pending");
                    if !ctx.will_discard() {
                        ctx.request_repaint();
                    }
                }
            }
            Err(e) => {
                self.disconnect();
                self.link_error = Some(e);
                ctx.request_repaint();
            }
        }
    }

    fn toggle_block(&mut self, ctx: &egui::Context, app: &AppNet) {
        // 命令以服务快照为准；pending 只影响开关显示。
        self.send(ctx, rule_actions(app).0.command(app.key.clone()));
    }

    /// 「关闭进程」的两步确认。详情卡和右键菜单共用，行为不会走偏。
    fn request_kill(&mut self, ctx: &egui::Context, app: &AppNet) {
        if !self.require_rule_actions() {
            return;
        }
        match kill_step(
            self.kill_confirm.as_ref(),
            &app.key,
            std::time::Instant::now(),
        ) {
            KillStep::Fire => {
                self.send(ctx, Cmd::Kill {
                    key: app.key.clone(),
                    exe: app.exe.clone(),
                });
                self.kill_confirm = None;
            }
            KillStep::Arm(until) => {
                self.kill_confirm = Some((app.key.clone(), until));
                self.notice = Some((tr("再点一次确认关闭进程", "Click again to confirm closing the process").into(), theme::WARN));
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
                        RichText::new(tr("天网哨兵", "Skynet Firewall"))
                            .size(theme::font::SECTION)
                            .strong()
                            .color(theme::TEXT),
                    );
                    // 域名本身就是入口：平时跟副标题同灰度，悬停提亮、光标变手型。
                    // 颜色必须在绘制前定，而悬停结果绘制后才有——所以用上一帧的
                    // 悬停状态决定这一帧的颜色，差一帧肉眼看不出来。
                    let hot = self.link_hot;
                    let text = RichText::new("· Skynet.Club").size(theme::font::SMALL).color(if hot {
                        theme::TEXT
                    } else {
                        theme::FAINT
                    });
                    let resp = ui
                        .add(egui::Label::new(text).sense(Sense::click()))
                        .on_hover_text(tr("打开 skynet.club", "Open skynet.club"));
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
                    if navtab(ui, tr("网络", "Network"), self.view == ViewKind::Network, None) {
                        self.view = ViewKind::Network;
                    }
                    ui.add_space(6.0);
                    let badge = self.visible_consent().then_some("1");
                    if navtab(ui, tr("上传授权", "Upload consent"), self.view == ViewKind::Privacy, badge) {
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

    fn visible_consent(&self) -> bool {
        self.snap.consent.is_some() && (self.rule_actions_available() || self.feed == Feed::Demo)
    }

    fn consent_modal(&mut self, ctx: &egui::Context) {
        if !self.visible_consent() {
            self.last_prompt_id = None;
            return;
        }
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
                    theme::SCRIM,
                );
            });
        egui::Area::new(egui::Id::new("consent_modal"))
            .order(egui::Order::Foreground)
            .fixed_pos(modal_pos)
            .show(ctx, |ui| {
                Frame::NONE
                    .fill(theme::MODAL_BG)
                    .stroke(Stroke::new(1.0, theme::WARN.gamma_multiply(0.75)))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(Margin::same(20))
                    .show(ui, |ui| {
                        ui.set_width(width - 40.0);
                        ui.horizontal(|ui| {
                            ui.add(egui::Image::new((tex.id(), vec2(22.0, 22.0))));
                            ui.add_space(6.0);
                            ui.label(
                                RichText::new(tr("是否允许该应用上传数据？", "Allow this app to upload data?"))
                                    .size(theme::font::TITLE)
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
                                            RichText::new(tr("● 已阻断", "● Blocked"))
                                                .size(theme::font::LABEL)
                                                .color(theme::DANGER),
                                        );
                                    });
                            });
                        });
                        ui.add_space(14.0);
                        let app_name = if p.app_name.is_empty() {
                            tr("未知应用", "Unknown app")
                        } else {
                            p.app_name.as_str()
                        };
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            ui.label(
                                RichText::new(app_name)
                                    .size(theme::font::SECTION)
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
                                            RichText::new(crate::tfmt!("发布者 {}", "Publisher {}", p.publisher))
                                                .size(theme::font::LABEL)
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
                                        .size(theme::font::LABEL)
                                        .monospace()
                                        .color(theme::FAINT),
                                )
                                .truncate(),
                            );
                        }
                        ui.add_space(2.0);
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(tr("远端", "Remote")).size(theme::font::SMALL).color(theme::FAINT));
                            ui.add(
                                egui::Label::new(
                                    RichText::new(&p.remote)
                                        .size(theme::font::SMALL)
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
                                (tr("后台上传", "Background upload"), human_bytes(p.bytes_up)),
                                (tr("下行", "Down"), human_bytes(p.bytes_down)),
                                (tr("长连接", "Long conn"), crate::tfmt!("{} 秒", "{} s", p.duration_secs)),
                            ] {
                                Frame::NONE
                                    .fill(theme::ROW_ALT)
                                    .stroke(Stroke::new(1.0, theme::SEP))
                                    .corner_radius(CornerRadius::same(4))
                                    .inner_margin(Margin::symmetric(8, 4))
                                    .show(ui, |ui| {
                                        ui.label(
                                            RichText::new(format!("{label} {value}"))
                                                .size(theme::font::SMALL)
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
                                                RichText::new(tr("判定", "Verdict"))
                                                    .size(theme::font::TINY)
                                                    .strong()
                                                    .color(theme::BG),
                                            );
                                        });
                                    ui.add_space(4.0);
                                    let reason = if p.reason.is_empty() {
                                        tr("该应用正在后台上传数据", "This app is uploading data in the background")
                                    } else {
                                        p.reason.as_str()
                                    };
                                    ui.label(
                                        RichText::new(reason).size(theme::font::BODY).strong().color(
                                            theme::WARN_TEXT,
                                        ),
                                    );
                                });
                            });
                        ui.add_space(6.0);
                        ui.label(
                            RichText::new(tr("仅基于行为元数据，未检查加密内容", "Based on behavioral metadata only; encrypted content is not inspected"))
                                .size(theme::font::LABEL)
                                .color(theme::FAINT),
                        );
                        ui.add_space(14.0);
                        let total_w = ui.available_width();
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 10.0;
                            let deny_w = (total_w * 0.57).max(180.0);
                            let allow_w = (total_w - deny_w - 10.0).max(120.0);
                            if ui
                                .add_enabled(
                                    self.rule_actions_available(),
                                    Button::new(
                                        RichText::new(tr("否 / 拦截（默认）", "No / Block (default)"))
                                            .size(theme::font::BODY)
                                            .strong()
                                            .color(theme::DANGER_TEXT),
                                    )
                                    .fill(theme::DANGER_BG)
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
                                .add_enabled(
                                    self.rule_actions_available(),
                                    Button::new(
                                        RichText::new(tr("是 / 允许", "Yes / Allow")).size(theme::font::BODY).color(theme::TEXT),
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
            self.send(ctx, c);
        }
    }

    fn privacy_view(&mut self, ui: &mut Ui) {
        let rules = self.snap.privacy_rules.clone();
        let pending = self.visible_consent();
        let writable = self.rule_actions_available();
        let mut cmd: Option<Cmd> = None;
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                Frame::NONE
                    .fill(theme::BG)
                    .inner_margin(Margin::symmetric(16, 12))
                    .show(ui, |ui| {
                        ui.label(RichText::new(tr("上传授权", "Upload consent")).size(theme::font::DISPLAY).strong().color(theme::TEXT));
                        ui.label(
                            RichText::new(tr("默认保护：可疑后台上传先拦截，再由你决定是否允许", "Default protection: suspicious background uploads are blocked first, then you decide"))
                                .size(theme::font::SMALL)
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
                                        RichText::new(if pending { tr("待处理请求 · 1", "Pending request · 1") } else { tr("待处理请求 · 0", "Pending requests · 0") })
                                            .size(theme::font::BODY)
                                            .strong()
                                            .color(theme::TEXT),
                                    );
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        ui.label(
                                            RichText::new(if pending { tr("有上传请求等待决定", "Upload requests waiting for a decision") } else { tr("当前没有待处理请求", "No pending requests") })
                                                .size(theme::font::SMALL)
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
                                    RichText::new(crate::tfmt!("授权规则 · {}", "Consent rules · {}", rules.len()))
                                        .size(theme::font::BODY)
                                        .strong()
                                        .color(theme::TEXT),
                                );
                                ui.label(
                                    RichText::new(tr("所有“允许 / 拦截”决定都从这里管理；撤销后下一次上传会重新询问。", "All allow/block decisions are managed here; after revoking, the next upload asks again."))
                                        .size(theme::font::LABEL)
                                        .color(theme::FAINT),
                                );
                                ui.add_space(6.0);
                                if rules.is_empty() {
                                    ui.label(RichText::new(tr("还没有授权规则。", "No consent rules yet.")).size(theme::font::SMALL).color(theme::FAINT));
                                }
                                for r in &rules {
                                    ui.separator();
                                    ui.horizontal(|ui| {
                                        ui.label(RichText::new(&r.app).size(theme::font::BODY).color(theme::TEXT));
                                        ui.label(
                                            RichText::new(if r.allow { tr("允许", "Allow") } else { tr("拦截", "Block") })
                                                .size(theme::font::LABEL)
                                                .color(if r.allow { theme::OK } else { theme::DANGER }),
                                        );
                                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                            if ui.add_enabled(writable, Button::new(RichText::new(tr("撤销", "Revoke")).size(theme::font::SMALL).color(theme::DANGER)).fill(theme::FIELD)).clicked() {
                                                cmd = Some(Cmd::PrivacySet { app: r.app.clone(), allow: None });
                                            }
                                            let flip = if r.allow { tr("改为拦截", "Change to block") } else { tr("改为允许", "Change to allow") };
                                            if ui.add_enabled(writable, Button::new(RichText::new(flip).size(theme::font::SMALL).color(theme::TEXT)).fill(theme::FIELD)).clicked() {
                                                cmd = Some(Cmd::PrivacySet { app: r.app.clone(), allow: Some(!r.allow) });
                                            }
                                        });
                                    });
                                }
                            });
                    });
            });
        if let Some(c) = cmd {
            self.send(ui.ctx(), c);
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
                    ui.label(RichText::new(tr("传感器活动", "Sensor activity")).size(theme::font::TITLE).color(theme::TEXT));
                    ui.add_space(8.0);
                    let (txt, color) = if active_total > 0 {
                        (crate::tfmt!("{active_total} 个正在使用", "{active_total} in use"), theme::WARN)
                    } else if snap.sensors.is_empty() {
                        (tr("未检测到使用记录", "No usage records detected").to_string(), theme::FAINT)
                    } else {
                        (tr("当前没有应用在用", "No app is using it right now").to_string(), theme::OK)
                    };
                    ui.label(RichText::new(txt).size(theme::font::SMALL).color(color));
                });
                ui.add_space(2.0);
                ui.label(
                    RichText::new(
                        tr("数据源：CapabilityAccessManager ConsentStore（只记录最近一次使用）", "Source: CapabilityAccessManager ConsentStore (last use only)"),
                    )
                    .size(theme::font::TINY)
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
                    crate::tfmt!(
                        "本机 {} 个应用正在监听 {} 个服务端口（不代表外网可达，入站是否放行取决于防火墙）：\n{}",
                        "{} apps listen on {} service ports (not necessarily reachable externally; inbound depends on the firewall):\\n{}",
                        sensitive_apps,
                        risky.len(),
                        crate::risk::describe_grouped(&ports)
                    )
                };

                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(crate::tfmt!("{} 个应用联网", "{} apps online", self.snap.apps.len()))
                            .size(theme::font::SECTION)
                            .strong()
                            .color(theme::TEXT),
                    );

                    ui.add_space(12.0);
                    ui.add(
                        egui::TextEdit::singleline(&mut self.query)
                            .hint_text(tr("搜应用 / 厂商 / 用户", "Search app / publisher / user"))
                            .desired_width(190.0)
                            .font(egui::TextStyle::Body),
                    );
                    // 账户筛选是单选：全部 / 系统 / 用户 / 应用（Demo 的 .seg 分段控件）
                    let owners: [(&str, OwnerFilter); 4] = [
                        (tr("全部", "All"), OwnerFilter::All),
                        (tr("系统", "System"), OwnerFilter::System),
                        (tr("用户", "User"), OwnerFilter::User),
                        (tr("应用", "App"), OwnerFilter::App),
                    ];
                    let opts: Vec<(&str, bool)> = owners
                        .iter()
                        .map(|(l, v)| (*l, self.owner == *v))
                        .collect();
                    if let Some(i) = seg_group(ui, &opts) {
                        self.owner = owners[i].1;
                    }

                    // 独立开关：有流量、只看敏感应用
                    ui.add_space(8.0);
                    filter_chip(ui, tr("有流量", "Active"), &mut self.only_active);
                    if sensitive_apps > 0 {
                        let label = crate::tfmt!("服务端口 {}", "Service port {}", sensitive_apps);
                        filter_chip_hint(ui, &label, &mut self.only_sensitive, Some(&risky_hint));
                    }

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        // 统计用「规则数」而不是「当前生效数」：
                        // 应用没开着时规则还在，数字不该跟着跳。
                        if self.snap.rule_count > 0 {
                            let stale = matches!(self.feed, Feed::Disconnected | Feed::Connecting);
                            let label = if stale { tr("旧规则数", "Last rule count") } else { tr("拦截规则", "Block rules") };
                            ui.label(
                                RichText::new(format!("{label} {} ", self.snap.rule_count))
                                    .size(theme::font::SMALL)
                                    .color(theme::WARN),
                            )
                            .on_hover_text(if stale {
                                tr("来自最后一次快照，不代表当前规则状态。", "From the last snapshot, not the current rule state.")
                            } else {
                                tr("统计规则数，不是 WFP 拦截次数。", "Counts rules, not connections blocked by WFP.")
                            });
                        }

                        if self.feed == Feed::Disconnected
                            && ui.add(Button::new(RichText::new(tr("重连服务", "Reconnect")).size(theme::font::MONO))
                                .min_size(vec2(88.0, 24.0))).clicked()
                        {
                            self.reconnect_now(ui.ctx());
                            ui.ctx().request_repaint();
                        }
                    });
                });
            });
    }

    /// 手动重连服务，不等退避计时。GUI 本身永远不提权。
    fn reconnect_now(&mut self, ctx: &egui::Context) {
        if self.feed != Feed::Disconnected || self.quitting {
            return;
        }
        self.reconnect_tries = self.reconnect_tries.saturating_add(1);
        match Helper::connect(ctx) {
            Ok(h) => {
                self.helper = Some(h);
                self.feed = Feed::Connecting;
                self.reconnect_at = None;
                self.link_error = None;
                self.notice = None;
            }
            Err(e) => {
                self.queue_reconnect();
                self.link_error = Some(e);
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
                    let (dot, dot_color) = self.status_label();
                    let hint = match self.feed {
                        Feed::Disconnected => self.link_error.as_deref().unwrap_or(tr("服务连接已断开", "The service connection has closed")),
                        Feed::Connecting => tr("等待本次连接的第一份快照", "Waiting for this connection's first snapshot"),
                        Feed::ReadOnly => tr("服务没有权限修改 WFP 规则", "The service cannot change WFP rules"),
                        Feed::Demo => tr("显示模拟流量，不连接服务", "Simulated traffic; no service connection"),
                        Feed::Live => tr("显示实时快照，可修改规则", "Live snapshots; rule changes available"),
                    };
                    ui.label(RichText::new(dot).size(theme::font::SMALL).color(dot_color)).on_hover_text(hint);
                    ui.label(RichText::new("·").size(theme::font::SMALL).color(theme::FAINT));

                    // 操作反馈不覆盖连接状态灯。
                    let (msg, color) = if let Some((m, c)) = &self.notice {
                        (m.clone(), *c)
                    } else if !self.pending_rules.is_empty() {
                        (tr("已下发，等待服务确认", "Request sent; awaiting confirmation").into(), theme::WARN)
                    } else if let Some(e) = self.snap.error.as_ref().filter(|_| matches!(self.feed, Feed::Live | Feed::ReadOnly)) {
                        (format!("{}: {e}", tr("采集异常", "Collection error")), theme::DANGER)
                    } else {
                        let status = match self.feed {
                            Feed::Disconnected => tr("自动重连", "Auto-retry"),
                            Feed::Connecting => tr("等待快照", "Waiting for data"),
                            Feed::Demo => tr("模拟流量", "Simulated traffic"),
                            Feed::ReadOnly => tr("仅观测", "Monitoring only"),
                            Feed::Live => tr("实时观测", "Live monitoring"),
                        };
                        (status.into(), theme::DIM)
                    };
                    ui.add(
                        egui::Label::new(RichText::new(&msg).size(theme::font::SMALL).color(color)).truncate(),
                    );

                    // 右：固定说明
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(
                            RichText::new(tr("天网哨兵 · 观测与按应用拦截", "Skynet Firewall · Monitor and block apps"))
                                .size(theme::font::SMALL)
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
        p.rect_filled(rect, 0.0, theme::CHART_BG);
        p.rect_stroke(
            rect,
            0.0,
            Stroke::new(1.0, theme::CHART_BORDER),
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
            tr("全机流量 · 近 1 分钟", "All traffic · last minute"),
            FontId::proportional(theme::font::BODY),
            theme::TEXT,
        );
        let rate_y = rect.top() + 15.0;
        let up_text = format!("↑ {} {}", up.0, up.1);
        p.text(
            pos2(rect.left() + 146.0, rate_y),
            Align2::LEFT_CENTER,
            &up_text,
            FontId::monospace(theme::font::MONO),
            theme::UP,
        );
        let up_w = up_text.chars().count() as f32 * 7.0;
        let down_text = format!("↓ {} {}", down.0, down.1);
        p.text(
            pos2(rect.left() + 146.0 + up_w + 14.0, rate_y),
            Align2::LEFT_CENTER,
            &down_text,
            FontId::monospace(theme::font::MONO),
            theme::DOWN,
        );

        if self.total.up.len() < 10 {
            p.text(
                pos2(rect.left() + 14.0, rect.top() + 40.0),
                Align2::LEFT_TOP,
                tr("采集中…", "Collecting…"),
                FontId::proportional(theme::font::TINY),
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
        let writable = self.rule_actions_available();
        // 右键菜单只置标志，动作在循环外做，避免借 self 的 UI 闭包里再借一次。
        let mut ctx_rule = None;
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

        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show_rows(ui, ROW_H, visible.len(), |ui, rows| {
                if visible.is_empty() {
                    ui.add_space(28.0);
                    ui.vertical_centered(|ui| {
                        let msg = if !self.snap.apps.is_empty() {
                            tr("没有匹配的应用（清掉筛选试试）", "No matching apps (try clearing filters)")
                        } else {
                            match self.feed {
                                Feed::Disconnected if self.sampled_at.is_none() => tr("服务未连接：请确认天网哨兵服务已安装并启动", "Service offline. Check that Skynet Firewall is installed and running."),
                                Feed::Connecting => tr("等待服务快照…", "Waiting for service data…"),
                                Feed::Disconnected => tr("最后一次快照没有联网进程", "No networked processes in the last snapshot"),
                                _ => tr("当前没有联网进程", "No networked processes"),
                            }
                        };
                        ui.label(RichText::new(msg).size(theme::font::BODY).color(theme::FAINT));
                    });
                    return;
                }

                for idx in rows {
                    let app = visible[idx];
                    if !app.exe.is_empty() && !self.app_icons.contains_key(&app.exe) {
                        let tex = extract_exe_icon(&app.exe).map(|img| {
                            ui.ctx().load_texture(&app.exe, img, egui::TextureOptions::LINEAR)
                        });
                        self.app_icons.insert(app.exe.clone(), tex);
                    }
                    let sel = self.selected.as_deref() == Some(app.key.as_str());
                    let (rect, _) =
                        ui.allocate_exact_size(vec2(ui.available_width(), ROW_H), Sense::hover());

                    // 行底色对齐 Demo：默认透明露底，选中 / 阻断（含叠加）才有底色。
                    let bg = if sel && app.blocked {
                        Some(theme::ROW_BLOCKED_SEL)
                    } else if sel {
                        Some(theme::ROW_SEL)
                    } else if app.blocked {
                        Some(theme::ROW_BLOCKED)
                    } else {
                        None
                    };
                    if let Some(bg) = bg {
                        ui.painter().rect_filled(rect, 0.0, bg);
                    }
                    // 底边线：Demo 的 .trow 每行都有 border-bottom #303430。
                    ui.painter().line_segment(
                        [pos2(rect.left(), rect.bottom()), pos2(rect.right(), rect.bottom())],
                        Stroke::new(1.0, theme::ROW_LINE),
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
                    let row_resp = ui.interact(rect, ui.id().with(("row", &app.key)), Sense::click());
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
                            format!("{} · {} · {}", app.name, crate::i18n::localize_service_text(&app.vendor), app.user),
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
                        let stale = matches!(self.feed, Feed::Connecting | Feed::Disconnected);
                        rule_status(ui, app, self.feed == Feed::Demo, stale);
                        ui.separator();
                        if !writable {
                            ui.disable();
                        }
                        let (primary, secondary) = rule_actions(app);
                        let pending = self.pending_rules.contains_key(&app.key);
                        if pending {
                            ui.label(RichText::new(tr("确认中", "Confirming…")).color(theme::WARN));
                        }
                        ui.add_enabled_ui(!pending, |ui| {
                            for action in std::iter::once(primary).chain(secondary) {
                                if action.button(ui) {
                                    ctx_rule = Some((app.key.clone(), action));
                                    ui.close();
                                }
                            }
                        });
                        // 上下两项之间用一条横向分割线分组。
                        ui.separator();
                        let (ktext, kfg) = if confirming {
                            (tr("确认关闭", "Confirm close"), theme::DANGER)
                        } else {
                            (tr("关闭进程", "End process"), theme::WARN)
                        };
                        if action_button(
                            ui,
                            ActionIcon::Power,
                            ktext,
                            kfg,
                            tr("强制结束该应用的进程（不可撤销）", "Force this app to quit; cannot be undone"),
                        ) {
                            ctx_kill = Some(app.key.clone());
                            ui.close();
                        }
                        ui.separator();
                        let pu = self.priv_ui.get(&app.key).copied().unwrap_or_default();
                        let (ul, uf) = if pu.upload_allowed {
                            (tr("禁止上传", "Block upload"), theme::WARN)
                        } else {
                            (tr("允许上传", "Upload allowed"), theme::DIM)
                        };
                        if action_button(ui, ActionIcon::Ban, ul, uf, tr("切换上传权限", "Toggle upload permission")) {
                            ctx_priv = Some((app.key.clone(), 0));
                            ui.close();
                        }
                        if pu.upload_allowed {
                            let (ll, lf) = if pu.upload_limit.is_some() {
                                (tr("取消上行限速", "Remove upload limit"), theme::DIM)
                            } else {
                                (tr("上行限速 10 KB/s", "Upload limit 10 KB/s"), theme::DIM)
                            };
                            if action_button(ui, ActionIcon::Check, ll, lf, tr("切换上行限速", "Toggle upload limit")) {
                                ctx_priv = Some((app.key.clone(), 1));
                                ui.close();
                            }
                        }
                        let (cl, cf) = if pu.long_conn {
                            (tr("禁止长连接", "Block long connections"), theme::WARN)
                        } else {
                            (tr("允许长连接", "Allow long connections"), theme::DIM)
                        };
                        if action_button(ui, ActionIcon::Ban, cl, cf, tr("切换后台长连接", "Toggle background long connections")) {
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
                        name_x,
                        y,
                    ) + 7.0;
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
                            badges.push((RowGlyph::Upload, theme::GLYPH_UPLOAD));
                        }
                        if app.conns > 1 {
                            badges.push((RowGlyph::Link, theme::GLYPH_LINK));
                        }
                        for s in &self.snap.sensors {
                            if s.app_name == app.name {
                                let (glyph, c) = match s.kind {
                                    crate::model::SensorKind::Microphone => {
                                        (RowGlyph::Mic, theme::WARN)
                                    }
                                    crate::model::SensorKind::Camera => {
                                        (RowGlyph::Camera, theme::DANGER)
                                    }
                                    crate::model::SensorKind::Location => {
                                        (RowGlyph::Location, theme::GLYPH_LOCATION)
                                    }
                                    crate::model::SensorKind::Accelerometer => {
                                        (RowGlyph::Accel, theme::GLYPH_ACCEL)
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
                                tr("采样中…", "Sampling…"),
                                FontId::proportional(theme::font::TINY),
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

        if let Some((key, action)) = ctx_rule {
            self.selected = Some(key.clone());
            self.user_picked = true;
            self.detail_open = true;
            self.send(ui.ctx(), action.command(key));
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
                self.request_kill(ui.ctx(), &app);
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
        let writable = self.rule_actions_available();
        let demo = self.feed == Feed::Demo;
        let stale = matches!(self.feed, Feed::Connecting | Feed::Disconnected);
        let (primary, _) = rule_actions(&app);
        let (switch_on, pending) = self.rule_switch_state(&app);
        let mut close_req = false;
        let mut rule_req = None;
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
                                    RichText::new(&app.name).size(theme::font::LARGE).color(theme::TEXT),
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
                        let sub = format!("{} · {}", crate::i18n::localize_service_text(&app.vendor), app.user);
                        ui.horizontal(|ui| {
                            let (label, fg, base) = kind_style(app.kind);
                            egui::Frame::NONE
                                .fill(base.gamma_multiply(0.12))
                                .corner_radius(CornerRadius::same(3))
                                .inner_margin(Margin::symmetric(5, 1))
                                .show(ui, |ui| {
                                    ui.label(RichText::new(label).size(theme::font::LABEL).color(fg));
                                });
                            if app.blocked {
                                egui::Frame::NONE
                                    .fill(theme::DANGER.gamma_multiply(0.16))
                                    .corner_radius(CornerRadius::same(3))
                                    .inner_margin(Margin::symmetric(5, 1))
                                    .show(ui, |ui| {
                                        ui.label(
                                            RichText::new(tr("已拦截", "Blocked")).size(theme::font::TINY).color(theme::DANGER),
                                        );
                                    });
                            }
                            ui.add(
                                egui::Label::new(
                                    RichText::new(&sub).size(theme::font::SMALL).color(theme::FAINT),
                                )
                                .truncate(),
                            )
                            .on_hover_text(&sub);
                        });

                        // 系统服务/核心进程必须写清楚在干什么，避免“看着眼生就关掉”。
                        let role = crate::procdesc::describe(&app.exe, app.kind);
                        if !role.role.is_empty() {
                            ui.add_space(6.0);
                            ui.label(RichText::new(tr("作用", "Effect")).size(theme::font::LABEL).color(theme::FAINT));
                            ui.add(
                                egui::Label::new(
                                    RichText::new(role.role).size(theme::font::LABEL).color(theme::DIM),
                                )
                                .wrap(),
                            );
                        }
                        if let Some(warning) = role.warning {
                            ui.add_space(4.0);
                            ui.add(
                                egui::Label::new(
                                    RichText::new(format!("⚠ {warning}")).size(theme::font::LABEL).color(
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
                        let vendor_text = if app.vendor == "未知" {
                            "—".to_string()
                        } else {
                            crate::i18n::localize_service_text(&app.vendor).into_owned()
                        };
                        kv(ui, tr("发布者", "Publisher"), &vendor_text);
                        kv(ui, tr("可执行文件", "Executable"), &short_exe(&app.exe));
                        kv(
                            ui,
                            tr("用户", "User"),
                            if app.user.is_empty() {
                                tr("无法读取（受保护进程）", "Unreadable (protected process)")
                            } else {
                                &app.user
                            },
                        );
                        rule_status(ui, &app, demo, stale);
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(tr("范围：应用双向连接", "Scope: both directions")).size(theme::font::SMALL).color(theme::FAINT));
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                let can_toggle = (writable || demo) && !pending && primary != RuleAction::RetryUnblock;
                                if ui.add_enabled_ui(can_toggle, |ui| intent_switch(ui, switch_on)).inner {
                                    rule_req = Some(if switch_on { RuleAction::Unblock } else { RuleAction::Block });
                                }
                                if pending {
                                    ui.label(RichText::new(tr("确认中", "Confirming…")).size(theme::font::SMALL).color(theme::WARN));
                                }
                            });
                        });
                        if app.rule_state.as_ref().is_some_and(|s| s.error.is_some())
                            && matches!(primary, RuleAction::RetryBlock | RuleAction::RetryUnblock)
                            && ui.add_enabled_ui(writable && !pending, |ui| primary.button(ui)).inner
                        {
                            rule_req = Some(primary);
                        }
                        if !app.blocked {
                            ui.horizontal(|ui| {
                                ui.label(RichText::new(tr("长连接", "Long conn")).size(theme::font::SMALL).color(theme::FAINT));
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    let mut on = pref.long_conn;
                                    if ui.add_enabled_ui(writable || demo, |ui| toggle_switch(ui, &mut on)).inner {
                                        pref.long_conn = on;
                                        pref_changed = true;
                                    }
                                    ui.label(
                                        RichText::new(if pref.long_conn { tr("后台长连接", "Background long conn") } else { tr("已禁止", "Blocked") })
                                            .size(theme::font::SMALL)
                                            .color(if pref.long_conn { theme::DIM } else { theme::FAINT }),
                                    );
                                });
                            });
                            ui.horizontal(|ui| {
                                ui.label(RichText::new(tr("上行", "Up")).size(theme::font::SMALL).color(theme::FAINT));
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    let mut on = pref.upload_allowed;
                                    if ui.add_enabled_ui(writable || demo, |ui| toggle_switch(ui, &mut on)).inner {
                                        pref.upload_allowed = on;
                                        pref_changed = true;
                                    }
                                    ui.label(
                                        RichText::new(if pref.upload_allowed { tr("允许上传", "Upload allowed") } else { tr("已禁止上传", "Upload blocked") })
                                            .size(theme::font::SMALL)
                                            .color(if pref.upload_allowed { theme::DIM } else { theme::DANGER }),
                                    );
                                });
                            });
                            if pref.upload_allowed {
                                ui.horizontal(|ui| {
                                    ui.label(RichText::new(tr("上行限速", "Upload limit")).size(theme::font::SMALL).color(theme::FAINT));
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        let mut on = pref.upload_limit.is_some();
                                        if ui.add_enabled_ui(writable || demo, |ui| toggle_switch(ui, &mut on)).inner {
                                            pref.upload_limit = if on { Some(10) } else { None };
                                            pref_changed = true;
                                        }
                                        ui.label(
                                            RichText::new(match pref.upload_limit {
                                                Some(r) => crate::tfmt!("限速 {r} KB/s", "Limit {r} KB/s"),
                                                None => tr("不限速", "No limit").into(),
                                            })
                                            .size(theme::font::SMALL)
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
                                        RichText::new(tr("仅限制上行带宽；握手、ACK 与下行不受影响", "Limits upload bandwidth only; handshakes, ACKs and downloads are unaffected"))
                                            .size(theme::font::TINY)
                                            .color(theme::FAINT),
                                    );
                                }
                            }
                        }
                        // 进程行：PID 右侧直接放「关闭进程」开关（两步确认，见 kill_confirm）。
                        {
                            let confirming = self
                                .kill_confirm
                                .as_ref()
                                .map(|(k, t)| k == &app.key && *t > std::time::Instant::now())
                                .unwrap_or(false);
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 10.0;
                                // 标签列与 kv 同宽（78px），值左对齐。
                                let (lrect, _) = ui.allocate_exact_size(vec2(78.0, 16.0), Sense::hover());
                                ui.painter().text(
                                    lrect.left_center(),
                                    Align2::LEFT_CENTER,
                                    tr("进程", "Process"),
                                    FontId::proportional(theme::font::SMALL),
                                    theme::FAINT,
                                );
                                let text = crate::tfmt!("{} 个 · PID {}", "{} · PID {}", app.pids.len(), pid_list(&app.pids));
                                ui.add(
                                    egui::Label::new(RichText::new(&text).size(theme::font::SMALL).color(theme::DIM))
                                        .truncate(),
                                )
                                .on_hover_text(&text);
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    if ui.add_enabled_ui(writable, |ui| kill_switch(ui, confirming)).inner {
                                        kill_req = true;
                                    }
                                });
                            });
                        }
                        kv_sep(ui);
                        kv(ui, tr("累计上行", "Total up"), &human_bytes(app.total_up));
                        kv(ui, tr("累计下行", "Total down"), &human_bytes(app.total_down));
                            });
                    }); // detail_top

                ui.add_space(12.0);
                ui.separator();
                ui.add_space(6.0);

                let demo_term = self.feed == Feed::Demo;
                let (tcp, udp) = self.terminal_history.rows(&app, demo_term);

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
                        let observed = demo_term || self.conn_tab == ConnTab::Tcp;
                        if term_dir_button(ui, Dir::Up, self.conn_dirs.up, TERM_UP, observed.then_some(up), dir_w) {
                            toggle_dir = Some(Dir::Up);
                        }
                        if term_dir_button(ui, Dir::Down, self.conn_dirs.down, TERM_DOWN, observed.then_some(down), dir_w) {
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
                        ConnTab::Tcp => tr("  没有 tcp 连接", "  no tcp connections"),
                        ConnTab::Udp => tr("  没有 udp 连接", "  no udp connections"),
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
                                        .size(theme::font::SMALL)
                                        .color(MATRIX_DIM),
                                );
                            } else if shown.len() as f32 * CONN_ROW_H <= TERM_BODY_H {
                                // 不足一屏：demo 和真实数据都把留白放上面。
                                ui.spacing_mut().item_spacing.y = 0.0;
                                let pad = (TERM_BODY_H - shown.len() as f32 * CONN_ROW_H).max(0.0);
                                ui.add_space(pad);
                                for c in shown {
                                    conn_row(ui, c, self.conn_dirs);
                                }
                            } else {
                                // show_rows 只渲染可见范围：浏览器这种几百条连接的应用，
                                // 全量绘制的开销是每帧几千次文字绘制，虚拟化后只剩几十次。
                                egui::ScrollArea::vertical()
                                    .id_salt(("connterm", &app.key, self.conn_tab == ConnTab::Tcp))
                                    .auto_shrink([false, false])
                                    .stick_to_bottom(true)
                                    .show_rows(ui, CONN_ROW_H, shown.len(), |ui, range| {
                                        for i in range {
                                            if let Some(c) = shown.get(i) {
                                                conn_row(ui, c, self.conn_dirs);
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
                        None => self.notice = Some((tr("至少保留一个方向显示", "Keep at least one direction visible").into(), theme::WARN)),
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
        if let Some(action) = rule_req {
            self.send(ui.ctx(), action.command(app.key.clone()));
        }
        if kill_req {
            self.request_kill(ui.ctx(), &app);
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
    fn logic(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        self.placement.bind(native_hwnd(frame));
        // eframe 在窗口隐藏时也驱动 logic，因而不会漏掉托盘命令、快照或重连。
        self.handle_tray(ctx);
        if !self.quitting {
            self.pump();
            self.drive_qa(ctx);
            self.try_reconnect(ctx);
        }
    }

    fn ui(&mut self, ui: &mut Ui, frame: &mut eframe::Frame) {
        self.sync_mini_chrome(frame);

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
                        // 去tr("最小化", "Minimize")会把 208×88 的小窗也收起来，用户就没有任何入口了。
                        self.leave_mini(ui.ctx());
                    } else {
                        self.notice =
                            Some((tr("已收进托盘；从托盘菜单可以真正退出", "Minimized to tray; use the tray menu to really quit").into(), theme::OK));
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
            self.quit_from_tray(ui.ctx());
        }

        if !self.quitting {
            self.draw(ui);
        }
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
        eprintln!("{}", crate::tfmt!("QA 截图失败：写不了 {path}", "QA screenshot failed: cannot write {path}"));
        return;
    };
    let mut enc = png::Encoder::new(std::io::BufWriter::new(file), w as u32, h as u32);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    let Ok(mut writer) = enc.write_header() else {
        eprintln!("{}", crate::tfmt!("QA 截图失败：写 PNG 头失败", "QA screenshot failed: PNG header write failed"));
        return;
    };
    if writer.write_image_data(&rgba).is_err() {
        eprintln!("{}", crate::tfmt!("QA 截图失败：写像素失败", "QA screenshot failed: pixel write failed"));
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
                        || crate::i18n::localize_service_text(&a.vendor).to_lowercase().contains(q)
        || a.user.to_lowercase().contains(q)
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
            rule_count: 0,
            notice: None,
            sensors: Vec::new(),
            sensor_devices: Vec::new(),
            sensor_history: Vec::new(),
            consent: None,
            privacy_rules: Vec::new(),
        }
    }

    fn frame(ctx: &egui::Context, s: &mut Sentinel, events: Vec<egui::Event>) {
        let mut raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1180.0, 720.0))),
            ..Default::default()
        };
        raw.events = events;
        let mut out = ctx.run_ui(raw, |ui| {
            s.pump();
            s.draw(ui);
        });
        // 测试里没人上传贴图，不清掉会在 Drop 时断言 panic
        out.textures_delta.clear();
    }

    #[test]
    fn offscreen_process_icons_are_not_loaded_until_visible() {
        let ctx = egui::Context::default();
        let mut snap = snapshot(false);
        let template = snap.apps[0].clone();
        snap.apps = (0..96).map(|i| AppNet {
            key: format!("p{i}"), name: format!("p{i}.exe"),
            exe: format!("Z:\\nonexistent-fw-qa\\p{i}.exe"), ..template.clone()
        }).collect();
        let mut s = Sentinel::for_test(snap);
        frame(&ctx, &mut s, vec![]);
        assert!((1..32).contains(&s.app_icons.len()), "viewport icon cache: {}", s.app_icons.len());
    }

    /// 测量 egui 逻辑和布局，不含窗口合成/GPU；不打开系统管道。
    #[test]
    #[ignore = "opt-in release microbenchmark"]
    fn bench_visible_process_rows() {
        for count in [32, 256, 1024] {
            let ctx = egui::Context::default();
            let mut snap = snapshot(false);
            let template = snap.apps[0].clone();
            snap.apps = (0..count).map(|i| AppNet {
                key: format!("sample-{i}"), name: format!("sample-{i}.exe"), ..template.clone()
            }).collect();
            let mut s = Sentinel::for_test(snap);
            for _ in 0..8 { frame(&ctx, &mut s, vec![]); }
            let mut us: Vec<_> = (0..64).map(|_| {
                let t = Instant::now();
                frame(&ctx, &mut s, vec![]);
                t.elapsed().as_micros()
            }).collect();
            us.sort_unstable();
            println!("process_rows={count} n=64 frame_us_p50={} frame_us_p95={}", us[31], us[60]);
        }
    }

    // 测试只写 NUL，不接真实服务，也不操作本机规则。
    fn fake_link(s: &mut Sentinel) -> std::sync::mpsc::Sender<String> {
        let (tx, rx) = std::sync::mpsc::channel();
        s.helper = Some(Helper {
            writer: File::options().write(true).open("NUL").unwrap(),
            rx,
        });
        s.feed = Feed::Connecting;
        s.reconnect_at = None;
        tx
    }

    #[test]
    fn retry_deadline_wakes_a_quiet_frame() {
        let ctx = egui::Context::default();
        // 先消费 egui 初始化时自带的立即重绘，再观察真正的空闲帧。
        let _ = ctx.run_logic(&egui::RawInput::default(), |_| {});
        let mut s = Sentinel::for_test(Snapshot::default());
        s.reconnect_at = Some(std::time::Instant::now() + Duration::from_secs(20));
        let (tx, rx) = std::sync::mpsc::channel();
        ctx.set_request_repaint_callback(move |request| {
            let _ = tx.send(request.delay);
        });
        let _ = ctx.run_logic(&egui::RawInput::default(), |ctx| s.try_reconnect(ctx));
        let delays: Vec<_> = rx.try_iter().collect();
        assert_eq!(delays.len(), 1, "{delays:?}");
        assert!(delays[0] > Duration::from_secs(10) && delays[0] <= Duration::from_secs(20), "{delays:?}");

        s.reconnect_at = None;
        let _ = ctx.run_logic(&egui::RawInput::default(), |ctx| s.try_reconnect(ctx));
        assert!(rx.try_recv().is_err(), "无截止时间时不能续帧");
    }

    #[test]
    fn qa_deadline_is_scheduled_without_drawing() {
        let ctx = egui::Context::default();
        let _ = ctx.run_logic(&egui::RawInput::default(), |_| {});
        let mut s = Sentinel::for_test(Snapshot::default());
        s.qa_quit_at = Some(Instant::now() + Duration::from_secs(10));
        let (tx, rx) = std::sync::mpsc::channel();
        ctx.set_request_repaint_callback(move |request| {
            let _ = tx.send(request.delay);
        });
        let _ = ctx.run_logic(&egui::RawInput::default(), |ctx| s.drive_qa(ctx));
        let delays: Vec<_> = rx.try_iter().collect();
        assert_eq!(delays.len(), 1, "{delays:?}");
        assert!(delays[0] > Duration::from_secs(5) && delays[0] <= Duration::from_secs(10), "{delays:?}");
        assert!(!s.quitting);
    }

    #[test]
    fn same_second_snapshots_advance_waves_even_on_disconnect() {
        let ctx = egui::Context::default();
        let mut s = Sentinel::for_test(Snapshot::default());
        let tx = fake_link(&mut s);
        let mut snap = snapshot(true);
        tx.send(serde_json::to_string(&snap).unwrap()).unwrap();
        snap.apps[0].up_bps = 250.0;
        tx.send(serde_json::to_string(&snap).unwrap()).unwrap();
        drop(tx);
        frame(&ctx, &mut s, vec![]);
        assert_eq!(s.total.up, [100.0, 250.0]);
        assert_eq!(s.waves["k1"].up, [100.0, 250.0]);
        assert_eq!(s.feed, Feed::Disconnected);
        assert_eq!(s.status_label().0, tr("○ 服务断开 · 旧数据", "○ Disconnected · Stale data"));
        assert!(s.sampled_at.is_some());
        assert!(s.mini_data().sampled_at.is_none());
        assert!(s.reconnect_at.is_some());
        assert!(!s.rule_actions_available());
        s.toggle_block(&ctx, &s.snap.apps[0].clone());
        assert!(!s.snap.apps[0].blocked, "断线时不能改旧快照");
    }

    #[test]
    fn queued_same_second_snapshots_preserve_terminal_reopen_order() {
        let ctx = egui::Context::default();
        let mut s = Sentinel::for_test(Snapshot::default());
        let tx = fake_link(&mut s);
        let mut both = snapshot(true);
        both.apps[0].conn_list = ["A", "B"]
            .into_iter()
            .map(|peer| Conn { proto: "tcp".into(), peer: peer.into(), ..Default::default() })
            .collect();
        let mut only_b = both.clone();
        only_b.apps[0].conn_list.remove(0);
        tx.send(serde_json::to_string(&both).unwrap()).unwrap();
        frame(&ctx, &mut s, vec![]);

        for snap in [&only_b, &both] {
            tx.send(serde_json::to_string(snap).unwrap()).unwrap();
        }
        frame(&ctx, &mut s, vec![]);
        let (rows, _) = s.terminal_history.rows(&s.snap.apps[0], false);
        let peers: Vec<_> = rows.iter().map(|row| row.peer.as_str()).collect();
        assert_eq!(peers, ["B", "A"], "同一绘制帧里先断开的端点应作为新连接排在末尾");
    }

    #[test]
    fn reconnect_waits_for_valid_snapshot_before_enabling_actions() {
        let mut s = Sentinel::for_test(snapshot(true));
        s.sampled_at = Some(Instant::now());
        let tx = fake_link(&mut s);
        tx.send("not JSON".into()).unwrap();
        s.pump();
        assert_eq!(s.feed, Feed::Connecting);
        assert!(!s.rule_actions_available());
        assert!(s.mini_data().sampled_at.is_none());

        tx.send(serde_json::to_string(&snapshot(false)).unwrap()).unwrap();
        s.pump();
        assert_eq!(s.feed, Feed::ReadOnly);
        assert_eq!(s.status_label().0, tr("● 已连接 · 只读", "● Connected · Read-only"));
        assert!(!s.rule_actions_available());
        assert!(s.mini_data().sampled_at.is_some());

        tx.send(serde_json::to_string(&snapshot(true)).unwrap()).unwrap();
        s.pump();
        assert_eq!(s.feed, Feed::Live);
        assert!(s.rule_actions_available());
    }

    #[test]
    fn keyboard_block_updates_only_the_switch_until_service_confirmation() {
        let ctx = egui::Context::default();
        let mut s = Sentinel::for_test(Snapshot::default());
        let tx = fake_link(&mut s);
        let mut initial = snapshot(true);
        initial.apps[0].rule_state = Some(crate::model::RuleState::default());
        tx.send(serde_json::to_string(&initial).unwrap()).unwrap();
        frame(&ctx, &mut s, vec![]);
        frame(&ctx, &mut s, vec![egui::Event::Key {
            key: egui::Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Default::default(),
        }]);
        assert_eq!(s.rule_switch_state(&s.snap.apps[0]), (true, true));
        assert!(!s.snap.apps[0].blocked, "命令送达不表示规则生效");
        assert!(!s.snap.apps[0].rule_state.as_ref().unwrap().effective);
        assert!(!s.snap.apps[0].rule_state.as_ref().unwrap().desired);
        let mut ack = initial;
        ack.apps[0].blocked = true;
        let state = ack.apps[0].rule_state.as_mut().unwrap();
        state.desired = true;
        state.effective = true;
        tx.send(serde_json::to_string(&ack).unwrap()).unwrap();
        frame(&ctx, &mut s, vec![]);
        assert_eq!(s.rule_switch_state(&s.snap.apps[0]), (true, false));
        assert!(s.snap.apps[0].blocked);
    }

    #[test]
    fn demo_detail_switch_is_local_reversible_and_never_confirms_wfp() {
        let ctx = egui::Context::default();
        let mut s = Sentinel::for_test(snapshot(false));
        s.feed = Feed::Demo;
        for expected in [true, false] {
            let app = s.snap.apps[0].clone();
            s.toggle_block(&ctx, &app);
            assert_eq!(s.snap.apps[0].blocked, expected);
            assert_eq!(s.snap.rule_count, usize::from(expected));
            assert!(s.helper.is_none() && s.snap.apps[0].rule_state.is_none());
        }
    }

    #[test]
    fn detail_switch_shows_pending_in_click_frame_and_rolls_back_on_failure() {
        use egui::epaint::Shape;
        let ctx = egui::Context::default();
        let mut s = Sentinel::for_test(Snapshot::default());
        let tx = fake_link(&mut s);
        let mut initial = snapshot(true);
        initial.apps[0].rule_state = Some(crate::model::RuleState::default());
        tx.send(serde_json::to_string(&initial).unwrap()).unwrap();
        let draw = |s: &mut Sentinel, events| {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1180.0, 720.0))),
                events,
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| { s.pump(); s.draw(ui); });
            out.textures_delta.clear();
            out.shapes
        };
        draw(&mut s, vec![]);
        let initial_shapes = draw(&mut s, vec![]);
        let labels: Vec<_> = initial_shapes.iter().filter_map(|s| match &s.shape {
            Shape::Text(t) => Some(t.galley.text()), _ => None,
        }).collect();
        assert!(!labels.contains(&tr("拦截", "Block")), "详情不能同时绘制第二个拦截按钮");
        assert!(labels.contains(&tr("网络拦截", "Network blocking")));
        let track_pos = |shapes: &[egui::epaint::ClippedShape]| {
            shapes.iter().filter_map(|s| match &s.shape {
                Shape::Rect(r) if r.rect.size() == vec2(26.0, 14.0) => Some(r.rect.center()),
                _ => None,
            }).min_by(|a, b| a.y.total_cmp(&b.y)).expect("详情拦截意图开关")
        };
        // 标签和轨道是同一个控件；点击轨道左侧的文字也应触发。
        let pos = track_pos(&initial_shapes) - vec2(34.0, 0.0);
        let click = |pressed| egui::Event::PointerButton {
            pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default(),
        };
        let is_on = |shapes: &[egui::epaint::ClippedShape]| {
            let pos = track_pos(shapes);
            shapes.iter().find_map(|shape| match &shape.shape {
                Shape::Circle(knob) if knob.radius == 5.0 && (knob.center.y - pos.y).abs() < 1.0
                    && (knob.center.x - pos.x).abs() < 13.0 => Some(knob.center.x > pos.x),
                _ => None,
            }).expect("找到同一位置下的详情开关旋钮")
        };
        assert!(!is_on(&initial_shapes));
        draw(&mut s, vec![egui::Event::PointerMoved(pos), click(true)]);
        let clicked_shapes = draw(&mut s, vec![click(false)]);
        assert_eq!(s.rule_switch_state(&s.snap.apps[0]), (true, true));
        assert!(is_on(&clicked_shapes), "点击帧应实际绘出打开的开关");
        assert!(clicked_shapes.iter().any(|s| matches!(&s.shape, Shape::Text(t)
            if t.galley.text() == tr("确认中", "Confirming…"))), "单次 UI 帧必须绘出确认标识");
        assert!(!s.snap.apps[0].blocked);
        assert!(!s.snap.apps[0].rule_state.as_ref().unwrap().effective);

        initial.notice = Some("阻断失败：测试拒绝".into());
        initial.apps[0].rule_state.as_mut().unwrap().error = Some("测试拒绝".into());
        tx.send(serde_json::to_string(&initial).unwrap()).unwrap();
        let failure_shapes = draw(&mut s, vec![]);
        assert_eq!(s.rule_switch_state(&s.snap.apps[0]), (false, false));
        assert!(!is_on(&failure_shapes), "失败快照应实际绘出关闭的开关");
        assert_eq!(s.snap.apps[0].rule_state, initial.apps[0].rule_state);
        assert_eq!(s.notice.as_ref().map(|(text, _)| text.as_str()), initial.notice.as_deref());
    }

    #[test]
    fn detail_kill_switch_arms_then_fires() {
        use egui::epaint::Shape;
        let ctx = egui::Context::default();
        let mut s = Sentinel::for_test(Snapshot::default());
        let tx = fake_link(&mut s);
        tx.send(serde_json::to_string(&snapshot(true)).unwrap()).unwrap();
        let draw = |s: &mut Sentinel, events| {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1180.0, 720.0))),
                events,
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| { s.pump(); s.draw(ui); });
            out.textures_delta.clear();
            out.shapes
        };
        draw(&mut s, vec![]);
        let shapes = draw(&mut s, vec![]);
        // 进程行是最下面的一行开关；取 y 最大的 26×14 轨道。
        let pos = shapes.iter().filter_map(|s| match &s.shape {
            Shape::Rect(r) if r.rect.size() == vec2(26.0, 14.0) => Some(r.rect.center()),
            _ => None,
        }).max_by(|a, b| a.y.total_cmp(&b.y)).expect("进程行的关闭进程开关");
        let click = |pressed| egui::Event::PointerButton {
            pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default(),
        };
        draw(&mut s, vec![egui::Event::PointerMoved(pos), click(true)]);
        draw(&mut s, vec![click(false)]);
        assert!(s.kill_confirm.is_some(), "第一次点只上膛");
        draw(&mut s, vec![click(true)]);
        draw(&mut s, vec![click(false)]);
        assert!(s.kill_confirm.is_none(), "3 秒内再点才真正发送关闭命令");
        let after = draw(&mut s, vec![]);
        assert!(after.iter().any(|s| matches!(&s.shape, Shape::Text(t)
            if t.galley.text() == tr("关闭进程", "End process"))), "开火后开关回到未上膛状态");
    }

    #[test]
    fn disconnect_restores_unblock_switch_and_disables_stale_actions() {
        let ctx = egui::Context::default();
        let mut s = Sentinel::for_test(Snapshot::default());
        let tx = fake_link(&mut s);
        let mut initial = snapshot(true);
        initial.apps[0].blocked = true;
        initial.apps[0].rule_state = Some(crate::model::RuleState {
            desired: true, effective: true, error: None,
        });
        tx.send(serde_json::to_string(&initial).unwrap()).unwrap();
        frame(&ctx, &mut s, vec![]);
        let key = s.snap.apps[0].key.clone();
        s.send(&ctx, RuleAction::Unblock.command(key.clone()));
        assert_eq!(s.rule_switch_state(&s.snap.apps[0]), (false, true));
        assert!(s.snap.apps[0].blocked);
        drop(tx);
        frame(&ctx, &mut s, vec![]);
        assert_eq!(s.rule_switch_state(&s.snap.apps[0]), (true, false));
        assert_eq!(s.snap.apps[0].rule_state, initial.apps[0].rule_state);
        s.send(&ctx, RuleAction::Unblock.command(key));
        assert_eq!(s.rule_switch_state(&s.snap.apps[0]), (true, false));
        assert!(!s.rule_actions_available());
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


    /// 关窗口的行为。这条判错了就是「关了窗口再也找不到」或者「想常驻却退出了」。
    ///
    /// 三种情况：
    ///   有托盘            → 收进托盘
    ///   没托盘但有浮窗    → 也只收起（浮窗就是「还在跑」的证据，不能骗人）
    ///   都没              → 只能真退出（否则没办法把窗口叫回来）
    #[test]
    fn mini_without_native_work_area_does_not_guess_a_screen_origin() {
        let mut app = Sentinel::for_test(Snapshot::default());
        let ctx = egui::Context::default();
        let mut output = ctx.run_ui(Default::default(), |ui| app.enter_mini(ui.ctx()));
        output.textures_delta.clear();
        let root = &output.viewport_output[&egui::ViewportId::ROOT];
        assert!(!root.commands.iter().any(|c| matches!(c, egui::ViewportCommand::OuterPosition(_))));
    }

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
        assert_eq!(msg, tr("服务未连接，无法操作", "Service offline; action unavailable"));
    }

    #[test]
    fn user_domain_is_stripped_in_the_table() {
        assert_eq!(short_user("DOMAIN\\alice"), "alice");
        assert_eq!(short_user("alice"), "alice");
        assert_eq!(short_user(""), "");
    }
}
