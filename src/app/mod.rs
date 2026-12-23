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
mod titlebar;
mod views;
mod table;
mod detail;
mod actions;
mod mini_view;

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

/// 便携（绿色）模式：没有已安装并运行的服务时，用 UAC 拉起自身做一次性后端
/// （`portable <gui_pid>`，隐藏窗口），界面退出它就退出。GUI 自身仍然不提权。
/// 返回 true = UAC 已接受、后端正在启动；false = 用户拒绝或无权限。
fn spawn_portable_service() -> bool {
    use std::os::windows::ffi::OsStrExt;
    use windows::core::PCWSTR;
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_HIDE;
    let Ok(exe) = std::env::current_exe() else {
        return false;
    };
    let mut exe_w: Vec<u16> = exe.as_os_str().encode_wide().collect();
    exe_w.push(0);
    let params = format!("portable {}", std::process::id());
    let mut params_w: Vec<u16> = params.encode_utf16().collect();
    params_w.push(0);
    let h = unsafe {
        ShellExecuteW(
            None,
            windows::core::w!("runas"),
            PCWSTR(exe_w.as_ptr()),
            PCWSTR(params_w.as_ptr()),
            PCWSTR::null(),
            SW_HIDE,
        )
    };
    (h.0 as isize) > 32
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
        // 便携（绿色）模式：服务没装也没在跑时，用 UAC 拉起自身做一次性后端；界面退出即退出。
        let portable_notice = if !demo && helper.is_none() {
            if spawn_portable_service() {
                Some((
                    tr("正在以管理员身份启动本地拦截后端…", "Starting the local blocking backend as administrator…").to_string(),
                    theme::WARN,
                ))
            } else {
                Some((
                    tr("未取得管理员授权：界面只读，拦截与规则不会生效", "Administrator approval not granted: UI is read-only; blocking and rules will not take effect").to_string(),
                    theme::DANGER,
                ))
            }
        } else {
            None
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
        this.notice = portable_notice;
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
        // 只统计「terminal 窗体里真正显示出来的行」：跟终端同源（terminal_history.rows），
        // 被拦截应用的终端按设计是空的、没有行，灯就不能亮。以前直接扫 app.conn_list，
        // 导致终端一片空白/全 0B 时两盏灯还在自己闪。
        let demo = self.feed == Feed::Demo;
        let (mut up, mut down) = (0.0_f64, 0.0_f64);
        {
            let (tcp, udp) = self.terminal_history.rows(app, demo);
            let shown: &[&Conn] = match self.conn_tab {
                ConnTab::Tcp => tcp.as_slice(),
                ConnTab::Udp => udp.as_slice(),
            };
            for c in shown {
                up += c.up_bps;
                down += c.down_bps;
            }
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
        // 用户没自己选过时：优先跟着「此刻最忙、有流量」的那一行，
        // 现在选中的行一旦动起来就钉住不再跳；都没流量才退回第一行。
        // 不能永远跟第一行：列表按累计流量排，第一名往往是早已安静的老应用，
        // 详情卡终端一直灰着，看起来就像终端没数据/坏了。
        if !self.user_picked {
            let current_bps = self
                .selected
                .as_ref()
                .and_then(|k| self.snap.apps.iter().find(|a| &a.key == k))
                .map(|a| a.bps())
                .unwrap_or(0.0);
            if current_bps < 1.0 {
                let busy = self
                    .snap
                    .apps
                    .iter()
                    .filter(|a| a.bps() >= 1.0)
                    .max_by(|a, b| a.bps().total_cmp(&b.bps()));
                match busy {
                    Some(a) => self.selected = Some(a.key.clone()),
                    None => {
                        if self.selected.is_none() {
                            self.selected = self.snap.apps.first().map(|a| a.key.clone());
                        }
                    }
                }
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

    /// 默认选中优先跟「此刻有流量」的行，别把详情卡终端定在早已安静的老应用上；
    /// 选中的行只要还在动就钉住，别处更忙也不跳。
    #[test]
    fn selection_prefers_busy_app_and_sticks_while_it_moves() {
        let mut snap = snapshot(false);
        for a in &mut snap.apps {
            a.up_bps = 0.0;
            a.down_bps = 0.0;
        }
        snap.apps[1].up_bps = 50.0; // k2 在传，k1 安静
        let mut s = Sentinel::for_test(snap.clone());
        s.sync_selection();
        assert_eq!(s.selected.as_deref(), Some("k2"), "应选有流量的 k2 而不是第一行 k1");

        // 现在 k1 比 k2 更忙，但 k2 还在动：不该跳走
        let mut snap2 = snap.clone();
        snap2.apps[0].down_bps = 9_999.0;
        s.snap = snap2;
        s.sync_selection();
        assert_eq!(s.selected.as_deref(), Some("k2"), "选中行还在动就不跟去别处");

        // k2 安静了 → 改跟最忙的 k1
        let mut snap3 = snap.clone();
        snap3.apps[1].up_bps = 0.0;
        snap3.apps[0].down_bps = 9_999.0;
        s.snap = snap3;
        s.sync_selection();
        assert_eq!(s.selected.as_deref(), Some("k1"));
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

    /// 被拦截应用的终端按设计是空的（没有行）：两盏灯不能自己闪。
    #[test]
    fn blink_stays_off_when_terminal_has_no_rows() {
        let mut snap = snapshot(false);
        snap.apps[0].blocked = true;
        snap.apps[0].conn_list = vec![Conn {
            proto: "tcp".into(),
            local_port: 51000,
            peer: "20.205.243.168:443".into(),
            state: "ESTAB".into(),
            up_bps: 500.0,
            down_bps: 500.0,
            ..Default::default()
        }];
        let mut s = Sentinel::for_test(snap);
        s.selected = Some("k1".into());
        s.detail_open = true;
        s.update_blink();
        assert!(
            s.up_blink.is_none() && s.down_blink.is_none(),
            "终端没有行（被拦截/空），灯不该闪"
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
