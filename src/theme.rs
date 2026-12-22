//! 视觉层：照搬 PhotoCraft 的语义 token 命名，只保留一个暗色主题
//! （Pro Medium Gray：#535353 面板 / #282828 画布）。
//!
//! 抄的是它的「命名与尺寸」，不是它那 14 套主题——编辑器才需要换肤。

use egui::{
    Color32, Context, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Stroke,
    TextStyle, Visuals,
};

pub const BG: Color32 = Color32::from_rgb(0x1f, 0x21, 0x1f);
pub const CHROME: Color32 = Color32::from_rgb(0x38, 0x3c, 0x38);
pub const DOCK: Color32 = Color32::from_rgb(0x34, 0x38, 0x34);
pub const ROW: Color32 = Color32::from_rgb(0x2d, 0x30, 0x2d);
pub const ROW_ALT: Color32 = Color32::from_rgb(0x27, 0x2a, 0x27);
pub const ROW_HOVER: Color32 = Color32::from_rgb(0x30, 0x35, 0x30);
pub const ROW_SEL: Color32 = Color32::from_rgb(0x3a, 0x43, 0x3a);
pub const FIELD: Color32 = Color32::from_rgb(0x41, 0x46, 0x41);
pub const FIELD_BORDER: Color32 = Color32::from_rgb(0x5b, 0x62, 0x5b);
pub const SEP: Color32 = Color32::from_rgb(0x46, 0x4b, 0x46);
pub const TEXT: Color32 = Color32::from_rgb(0xee, 0xf2, 0xee);
pub const DIM: Color32 = Color32::from_rgb(0xad, 0xb5, 0xad);
pub const FAINT: Color32 = Color32::from_rgb(0x85, 0x8d, 0x85);
pub const ACCENT: Color32 = Color32::from_rgb(0x91, 0xb6, 0xe2);
pub const OK: Color32 = Color32::from_rgb(0x8f, 0xc9, 0x9b);
/// Demo 的 `--green`：状态栏提示、选中行左缘内阴影、状态圆点用。
pub const GREEN: Color32 = Color32::from_rgb(0x9b, 0xc9, 0xa9);
pub const WARN: Color32 = Color32::from_rgb(0xe0, 0xa9, 0x4a);
pub const DANGER: Color32 = Color32::from_rgb(0xe4, 0x8b, 0x8b);

// ── 结构 / 面板 ───────────────────────────────────────────────────────────
/// 列表行底边线（Demo 的 border-bottom #303430）。
pub const ROW_LINE: Color32 = Color32::from_rgb(0x30, 0x34, 0x30);
/// 表头底色（Demo 的 .thead #333733）。
pub const HEADER_BG: Color32 = Color32::from_rgb(0x33, 0x37, 0x33);
/// 授权弹窗底色（数值与 ROW_LINE 相同，语义是弹窗面）。
pub const MODAL_BG: Color32 = Color32::from_rgb(0x30, 0x34, 0x30);
/// 弹窗遮罩 rgba(7,9,7,.62)（Demo 的 .overlay）。等价于 from_rgba_unmultiplied(7,9,7,158)，
/// 写成预乘常量是因为 from_rgba_unmultiplied 不是 const fn。
pub const SCRIM: Color32 = Color32::from_rgba_premultiplied(4, 6, 4, 158);
/// 被拦截行底、被拦截且选中的行底。
pub const ROW_BLOCKED: Color32 = Color32::from_rgb(0x3a, 0x29, 0x29);
pub const ROW_BLOCKED_SEL: Color32 = Color32::from_rgb(0x44, 0x30, 0x30);
/// 分段控件容器底。
pub const SEG_BG: Color32 = Color32::from_rgb(0x2b, 0x2e, 0x2b);
/// 激活的 chip / 分段按钮底。
pub const CHIP_ON: Color32 = Color32::from_rgb(0x4d, 0x53, 0x4d);
/// 标题栏导航页签激活底（边用 FIELD_BORDER）。
pub const TAB_ACTIVE: Color32 = Color32::from_rgb(0x48, 0x4e, 0x48);

// ── 状态 / 语义色 ─────────────────────────────────────────────────────────
/// 上行 / 下行（终端灯、总览速率、连接速率）。上行暖红、下行绿。
pub const UP: Color32 = Color32::from_rgb(0xff, 0x9a, 0x8a);
pub const DOWN: Color32 = Color32::from_rgb(0x7f, 0xd9, 0x9a);
/// 弹窗里理由文字（偏暖的亮黄）。
pub const WARN_TEXT: Color32 = Color32::from_rgb(0xff, 0xd5, 0x8a);
/// 危险操作的文字 / 底色（「否 / 拦截」按钮）。
pub const DANGER_TEXT: Color32 = Color32::from_rgb(0xff, 0xd0, 0xd0);
pub const DANGER_BG: Color32 = Color32::from_rgb(0x47, 0x34, 0x34);
/// 危险计数胶囊上的深色字。
pub const DANGER_BADGE_TEXT: Color32 = Color32::from_rgb(0x1e, 0x11, 0x11);
/// 标题栏关闭按钮悬停底。
pub const CLOSE_HOVER: Color32 = Color32::from_rgb(0xc0, 0x3a, 0x3a);
/// 柔和的绿（链接、开关边、激活 chip 边）。
pub const GREEN_LINE: Color32 = Color32::from_rgb(0x7f, 0xa8, 0x8c);
/// 灯的熄灭色。
pub const LAMP_OFF: Color32 = Color32::from_rgb(0x45, 0x45, 0x45);

// ── 徽标 / 图形 ───────────────────────────────────────────────────────────
/// 类型徽标的前景（亮）；基准色 app=OK、service=WARN、system=ACCENT。
pub const BADGE_APP_FG: Color32 = Color32::from_rgb(0xb8, 0xd8, 0xae);
pub const BADGE_SERVICE_FG: Color32 = Color32::from_rgb(0xe0, 0xc2, 0x7c);
pub const BADGE_SYSTEM_FG: Color32 = Color32::from_rgb(0xb6, 0xc6, 0xde);
/// 行内状态徽标：上传受限 / 长连接 / 位置 / 加速度（麦克风用 WARN、摄像头用 DANGER）。
pub const GLYPH_UPLOAD: Color32 = Color32::from_rgb(0x7f, 0xb8, 0xc9);
pub const GLYPH_LINK: Color32 = Color32::from_rgb(0xd9, 0xb8, 0xf0);
pub const GLYPH_LOCATION: Color32 = Color32::from_rgb(0x7f, 0xb2, 0xe5);
pub const GLYPH_ACCEL: Color32 = Color32::from_rgb(0x9f, 0xd6, 0xa9);

// ── 波形图 ────────────────────────────────────────────────────────────────
/// 每行的小波形（正常 / 被拦截）；总览图网格、上行线（下行用 GREEN）。
pub const WAVE: Color32 = Color32::from_rgb(0x7f, 0xa8, 0xd9);
pub const WAVE_BLOCKED: Color32 = Color32::from_rgb(0xc9, 0x87, 0x87);
pub const WAVE_GRID: Color32 = Color32::from_rgb(0x25, 0x2b, 0x25);
pub const WAVE_UP: Color32 = Color32::from_rgb(0x8f, 0xb3, 0xdd);
/// 全机流量卡片的底与边。
pub const CHART_BG: Color32 = Color32::from_rgb(0x1b, 0x1e, 0x1b);
pub const CHART_BORDER: Color32 = Color32::from_rgb(0x34, 0x3a, 0x34);

// ── 开关 / 控件 ───────────────────────────────────────────────────────────
/// 开关轨道：开（绿）/ 关；旋钮用 TEXT。
pub const SWITCH_ON: Color32 = Color32::from_rgb(0x6d, 0xa3, 0x7a);
pub const SWITCH_OFF: Color32 = Color32::from_rgb(0x4c, 0x53, 0x4c);
/// 限速 chip：激活字色、未激活底。
pub const CHIP_ACTIVE_FG: Color32 = Color32::from_rgb(0xd9, 0xec, 0xdc);
pub const CHIP_OFF_BG: Color32 = Color32::from_rgb(0x23, 0x27, 0x23);
/// 标题栏「哨兵模式」按钮（常态 / 悬停）。
pub const SENTINEL_BG: Color32 = Color32::from_rgb(0x2f, 0x3b, 0x2f);
pub const SENTINEL_BORDER: Color32 = Color32::from_rgb(0x52, 0x64, 0x52);
pub const SENTINEL_FG: Color32 = Color32::from_rgb(0xb9, 0xdf, 0xbf);
pub const SENTINEL_HOVER_BG: Color32 = Color32::from_rgb(0x37, 0x47, 0x37);
pub const SENTINEL_HOVER_FG: Color32 = Color32::from_rgb(0xdd, 0xff, 0xe2);

/// 连接终端（Matrix 配色：黑底荧光绿，自成一套；与主界面工程灰刻意分开）。
pub mod term {
    use egui::Color32;
    /// 连接行主文字 / 次级文字 / 底色。
    pub const TEXT: Color32 = Color32::from_rgb(0xd7, 0xe3, 0xd7);
    pub const DIM: Color32 = Color32::from_rgb(0x7f, 0x9f, 0x7f);
    pub const BG: Color32 = Color32::from_rgb(0x10, 0x15, 0x10);
    /// TCP/UDP 分段开关：激活页签底、外框底、外框边、滑块底、激活/未激活字色、未激活页签底。
    /// 滑块边 = OK × 0.45。
    pub const TAB_ON: Color32 = Color32::from_rgb(0x28, 0x36, 0x1e);
    pub const SWITCH_BG: Color32 = Color32::from_rgb(0x15, 0x1a, 0x15);
    pub const SWITCH_BORDER: Color32 = Color32::from_rgb(0x25, 0x2c, 0x25);
    pub const THUMB: Color32 = Color32::from_rgb(0x26, 0x33, 0x29);
    pub const TAB_ON_TEXT: Color32 = Color32::from_rgb(0xd5, 0xec, 0xda);
    pub const TAB_OFF_TEXT: Color32 = Color32::from_rgb(0x73, 0x7d, 0x73);
    pub const TAB_OFF_BG: Color32 = Color32::from_rgb(0x1e, 0x1e, 0x1e);
}

/// 全部字号（逻辑像素）。界面里一律引用这里，不散写数字。
pub mod font {
    pub const MICRO: f32 = 8.0;
    pub const MINI: f32 = 9.5;
    pub const TINY: f32 = 10.0;
    pub const LABEL: f32 = 10.5;
    pub const SMALL: f32 = 11.0;
    pub const MONO: f32 = 11.5;
    pub const BODY: f32 = 12.0;
    pub const SECTION: f32 = 13.0;
    pub const SUBHEAD: f32 = 13.5;
    pub const LARGE: f32 = 14.0;
    pub const TITLE: f32 = 15.0;
    pub const DISPLAY: f32 = 16.0;
}

/// 系统里可能存在的 CJK 字体，按优先级。自带字体文件是后面的事（跨平台打包时再内嵌）。
const CJK_CANDIDATES: &[&str] = &[
    "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
    "/usr/share/fonts/opentype/noto/NotoSansCJKsc-Regular.otf",
    "/usr/share/fonts/truetype/noto/NotoSansCJK-Regular.ttc",
    "/usr/share/fonts/truetype/wqy/wqy-microhei.ttc",
    "/System/Library/Fonts/PingFang.ttc",
    "C:\\Windows\\Fonts\\msyh.ttc",
    "C:\\Windows\\Fonts\\msyh.ttf",
];

pub fn install(ctx: &Context) {
    install_fonts(ctx);

    ctx.all_styles_mut(|style| {
        let mut v = Visuals::dark();
        v.panel_fill = BG;
        v.window_fill = Color32::from_rgb(0x34, 0x39, 0x34);
        v.window_stroke = Stroke::new(1.0, FIELD_BORDER);
        v.window_corner_radius = CornerRadius::same(6);
        v.extreme_bg_color = FIELD;
        v.faint_bg_color = ROW_ALT;
        v.override_text_color = Some(TEXT);
        v.selection.bg_fill = ACCENT.gamma_multiply(0.30);
        v.selection.stroke = Stroke::new(1.0, ACCENT);

        v.widgets.noninteractive.bg_fill = DOCK;
        v.widgets.noninteractive.weak_bg_fill = DOCK;
        v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, SEP);
        v.widgets.noninteractive.corner_radius = CornerRadius::same(2);

        v.widgets.inactive.bg_fill = FIELD;
        v.widgets.inactive.weak_bg_fill = FIELD;
        v.widgets.inactive.bg_stroke = Stroke::new(1.0, FIELD_BORDER);
        v.widgets.inactive.corner_radius = CornerRadius::same(3);

        v.widgets.hovered.bg_fill = ROW_HOVER;
        v.widgets.hovered.weak_bg_fill = ROW_HOVER;
        v.widgets.hovered.bg_stroke = Stroke::new(1.0, ACCENT);
        v.widgets.hovered.corner_radius = CornerRadius::same(3);

        v.widgets.active.bg_fill = ROW_SEL;
        v.widgets.active.weak_bg_fill = ROW_SEL;
        v.widgets.active.bg_stroke = Stroke::new(1.0, ACCENT);
        v.widgets.active.corner_radius = CornerRadius::same(3);

        style.visuals = v;
        style.text_styles = [
            (TextStyle::Small, FontId::proportional(font::LABEL)),
            (TextStyle::Body, FontId::proportional(font::BODY)),
            (TextStyle::Button, FontId::proportional(font::BODY)),
            (TextStyle::Heading, FontId::proportional(font::SUBHEAD)),
            (TextStyle::Monospace, FontId::monospace(font::MONO)),
        ]
        .into();
        style.spacing.item_spacing = egui::vec2(8.0, 5.0);
        style.spacing.button_padding = egui::vec2(10.0, 4.0);
    });
}

/// 把系统字体文件映射进地址空间，而不是整份读进堆。
///
/// 中文字体动辄 20MB；`fs::read` 会把它记成进程私有提交内存，任务管理器里
/// 就是实打实的二十多兆。映射页由系统按需调入、随时回收，且属于可共享的
/// 文件页，不计入私有工作集。
#[cfg(windows)]
fn map_font_file(path: &str) -> Option<&'static [u8]> {
    // 托盘收放会反复装/卸字体；映射只做一次，别每次恢复窗口都多占一段地址空间。
    static MAPPED: std::sync::OnceLock<&'static [u8]> = std::sync::OnceLock::new();
    if let Some(bytes) = MAPPED.get() {
        return Some(*bytes);
    }
    let bytes = map_font_file_uncached(path)?;
    let _ = MAPPED.set(bytes);
    Some(bytes)
}

#[cfg(windows)]
fn map_font_file_uncached(path: &str) -> Option<&'static [u8]> {
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::Storage::FileSystem::{
        CreateFileW, GetFileSizeEx, FILE_ATTRIBUTE_NORMAL, FILE_GENERIC_READ, FILE_SHARE_READ,
        OPEN_EXISTING,
    };
    use windows::Win32::System::Memory::{
        CreateFileMappingW, MapViewOfFile, FILE_MAP_READ, PAGE_READONLY,
    };

    let wide: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        let file = CreateFileW(
            PCWSTR(wide.as_ptr()),
            FILE_GENERIC_READ.0,
            FILE_SHARE_READ,
            None,
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            None,
        )
        .ok()?;

        let mut size = 0i64;
        let size_ok = GetFileSizeEx(file, &mut size).is_ok() && size > 0;
        let mapping = if size_ok {
            CreateFileMappingW(file, None, PAGE_READONLY, 0, 0, PCWSTR::null()).ok()
        } else {
            None
        };
        let _ = CloseHandle(file);

        // 文件句柄关掉后映射仍然有效，只有 UnmapViewOfFile 才会释放。
        let mapping = mapping?;
        let view = MapViewOfFile(mapping, FILE_MAP_READ, 0, 0, 0);
        let _ = CloseHandle(mapping);
        if view.Value.is_null() {
            return None;
        }
        Some(std::slice::from_raw_parts(
            view.Value.cast::<u8>(),
            size as usize,
        ))
    }
}

/// 优先映射，失败再退回读文件（例如某些精简系统禁用了映射）。
fn load_cjk_font(path: &str) -> Option<FontData> {
    #[cfg(windows)]
    if let Some(bytes) = map_font_file(path) {
        return Some(FontData::from_static(bytes));
    }
    let bytes = std::fs::read(path).ok()?;
    Some(FontData::from_owned(bytes))
}

fn install_fonts(ctx: &Context) {
    let mut fonts = FontDefinitions::default();
    // QA/压测：FWMON_NO_CJK=1 跳过系统 CJK 字体，用来量字体占多少内存。
    let skip_cjk = std::env::var("FWMON_NO_CJK").ok().as_deref() == Some("1");
    for path in CJK_CANDIDATES.iter().filter(|_| !skip_cjk) {
        let Some(data) = load_cjk_font(path) else {
            continue;
        };
        let name = "cjk".to_owned();
        fonts
            .font_data
            .insert(name.clone(), std::sync::Arc::new(data));
        fonts
            .families
            .entry(FontFamily::Proportional)
            .or_default()
            .insert(0, name.clone());
        // 等宽也要能显示中文，否则版本号旁边的说明会变成方块。
        fonts
            .families
            .entry(FontFamily::Monospace)
            .or_default()
            .push(name);
        break;
    }
    // 再补一张含下标/数学符号的拉丁字体垫底：Noto Sans CJK 里没有 U+209A(ₚ)
    // 这类字符，不垫就会渲染成空方块（界面上看着像坏了）。
    const LATIN_FALLBACK: &str = "/usr/share/fonts/truetype/noto/NotoSans-Regular.ttf";
    if let Ok(bytes) = std::fs::read(LATIN_FALLBACK) {
        let name = "latin_fallback".to_owned();
        fonts.font_data.insert(
            name.clone(),
            std::sync::Arc::new(FontData::from_owned(bytes)),
        );
        // push 到末尾 = 最后才回退到它，不会抢中文的字形。
        fonts
            .families
            .entry(FontFamily::Proportional)
            .or_default()
            .push(name.clone());
        fonts
            .families
            .entry(FontFamily::Monospace)
            .or_default()
            .push(name);
    }
    ctx.set_fonts(fonts);
}

/// 窗口/任务栏图标。用 256px 原图，系统按 DPI 缩小；托盘另外用 64px。
pub fn window_icon() -> Option<egui::IconData> {
    const PNG: &[u8] = include_bytes!("../assets/icon-256.png");
    let mut decoder = png::Decoder::new(PNG);
    decoder.set_transformations(
        png::Transformations::normalize_to_color8() | png::Transformations::ALPHA,
    );
    let mut reader = decoder.read_info().ok()?;
    let mut buf = vec![0; reader.output_buffer_size()];
    let info = reader.next_frame(&mut buf).ok()?;
    let (w, h) = (info.width, info.height);
    let len = info.buffer_size();
    if w == 0 || h == 0 || len != (w as usize) * (h as usize) * 4 {
        return None;
    }
    buf.truncate(len);
    Some(egui::IconData {
        rgba: buf,
        width: w,
        height: h,
    })
}
