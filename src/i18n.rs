//! 渐进式双语文案。默认跟随系统界面语言（中文 Windows → 中文，其他 → English）；
//! `FWMON_LANG=zh` / `FWMON_LANG=en` 强制指定。
//!
//! - 静态短句：`tr("中文", "English")`
//! - 带格式参数：`crate::tfmt!("已阻断（{} 个进程）", "Blocked ({} processes)", n)`

use std::sync::OnceLock;

/// 语言标签 → 是否英文。非中文标签一律不算英文（"eng"/"fr" 退回中文），只有显式 en* 才切入英文。
fn tag_is_en(tag: &str) -> bool {
    matches!(tag.split(['-', '_']).next(), Some(l) if l.eq_ignore_ascii_case("en"))
}

/// 系统界面语言是不是中文（Windows：LANGID 主语言 ID 0x04）。
pub fn langid_is_chinese(langid: u16) -> bool {
    (langid & 0x03FF) == 0x04
}

fn system_is_chinese() -> bool {
    #[cfg(windows)]
    {
        let id = unsafe { windows::Win32::Globalization::GetUserDefaultUILanguage() };
        langid_is_chinese(id)
    }
    #[cfg(not(windows))]
    {
        let locale = std::env::var("LC_ALL")
            .or_else(|_| std::env::var("LC_MESSAGES"))
            .or_else(|_| std::env::var("LANG"))
            .unwrap_or_default();
        locale.to_ascii_lowercase().starts_with("zh")
    }
}

/// 是否英文界面。`FWMON_LANG` 显式指定优先，否则跟随系统界面语言。
pub fn is_en() -> bool {
    static EN: OnceLock<bool> = OnceLock::new();
    *EN.get_or_init(|| match std::env::var("FWMON_LANG") {
        Ok(tag) if !tag.is_empty() => tag_is_en(&tag),
        _ => !system_is_chinese(),
    })
}

pub fn tr(zh: &'static str, en: &'static str) -> &'static str {
    if is_en() {
        en
    } else {
        zh
    }
}

/// 服务端快照里的少数描述文字（厂商名、占位标记）由服务进程生成，跟服务自己的语言走，
/// 跟 GUI 的 FWMON_LANG 无关；显示前在界面侧按当前语言翻一下。
pub fn localize_service_text(s: &str) -> std::borrow::Cow<'_, str> {
    use std::borrow::Cow;
    if !is_en() {
        return Cow::Borrowed(s);
    }
    let en = match s {
        "未知" => "Unknown",
        "未知应用" => "Unknown app",
        "应用未运行" => "Not running",
        "腾讯" => "Tencent",
        "字节跳动" => "ByteDance",
        "阿里巴巴" => "Alibaba",
        "网易" => "NetEase",
        _ => return Cow::Borrowed(s),
    };
    Cow::Borrowed(en)
}

/// 带格式参数的双语文案：`tfmt!("中文 {}", "English {}", x)`。
#[macro_export]
macro_rules! tfmt {
    ($zh:literal, $en:literal $(, $arg:expr)* $(,)?) => {
        if $crate::i18n::is_en() {
            format!($en $(, $arg)*)
        } else {
            format!($zh $(, $arg)*)
        }
    };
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
            assert!(tag_is_en(tag));
        }
        for tag in ["zh-CN", "zh", "eng", "fr", ""] {
            assert!(!tag_is_en(tag), "{tag} 不应判为英文");
        }
    }

    #[test]
    fn langid_primary_language_detects_chinese_variants() {
        for id in [0x0804u16, 0x0404, 0x0C04, 0x1004] {
            assert!(langid_is_chinese(id), "{id:#06x} 应判为中文");
        }
        for id in [0x0409u16, 0x0809, 0x0411, 0x0407] {
            assert!(!langid_is_chinese(id), "{id:#06x} 不应判为中文");
        }
    }
}
