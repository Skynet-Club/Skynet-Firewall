//! 渐进式双语文案。默认中文；GUI 进程设置 FWMON_LANG=en 使用已翻译的英文界面。

use std::sync::OnceLock;

fn localized(tag: Option<&str>, zh: &'static str, en: &'static str) -> &'static str {
    match tag.and_then(|s| s.split(['-', '_']).next()) {
        Some(lang) if lang.eq_ignore_ascii_case("en") => en,
        _ => zh,
    }
}

pub fn tr(zh: &'static str, en: &'static str) -> &'static str {
    static TAG: OnceLock<Option<String>> = OnceLock::new();
    localized(
        TAG.get_or_init(|| std::env::var("FWMON_LANG").ok())
            .as_deref(),
        zh,
        en,
    )
}

pub mod table {
    /// 表头列名
    pub const HEADER_PROCESS: &str = "进程 / 服务";
    pub const HEADER_VENDOR: &str = "厂商";
    pub const HEADER_USER: &str = "用户";
    pub const HEADER_PORT: &str = "端口";
    pub const HEADER_UP: &str = "上行";
    pub const HEADER_DOWN: &str = "下行";
    pub const HEADER_BANDWIDTH: &str = "带宽";
    /// 波形列说明
    pub const WAVE_HINT: &str = "网络占用（近 1 分钟）";
    /// 「{列名}：按此排序」里的后半段
    pub const SORT_BY: &str = "按此排序";
}

pub mod kind {
    pub const APP: &str = "应用";
    pub const SERVICE: &str = "服务";
    pub const SYSTEM: &str = "系统";
}

pub mod time {
    pub const SECONDS: &str = "秒";
    pub const MINUTES: &str = "分";
    pub const HOURS: &str = "小时";
}

pub mod common {
    pub const SWITCH: &str = "开关";
}

pub mod sentinel {
    pub const MODE: &str = "哨兵模式";
    pub const MODE_HINT: &str = "进入哨兵模式（不占任务栏，托盘保留入口）";
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn english_locale_tags_select_english_not_just_any_non_chinese_tag() {
        for tag in ["en", "EN-us", "en_GB"] {
            assert_eq!(localized(Some(tag), "进程", "Process"), "Process");
        }
        for tag in [None, Some(""), Some("zh-CN"), Some("eng"), Some("fr")] {
            assert_eq!(localized(tag, "进程", "Process"), "进程");
        }
    }
}
