//! 进程 / 服务说明。
//!
//! 列表里混着用户应用、Windows 服务和系统核心进程。对 svchost 这类宿主，
//! 只写“服务”不够——用户不知道结束它会牵连什么。这里给常见系统进程一句
//! 作用说明和风险提示，详情卡直接展示。

use crate::model::AppKind;

pub struct ProcRole {
    /// 这个程序/进程是干什么的。
    pub role: &'static str,
    /// 结束它的后果；没有额外风险就是空。
    pub warning: Option<&'static str>,
    /// 是否系统关键进程（用于更醒目的警示）。
    pub critical: bool,
}

pub fn describe(exe: &str, kind: AppKind) -> ProcRole {
    let base = exe
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or(exe)
        .to_ascii_lowercase();
    let m = |role, warning, critical| ProcRole {
        role,
        warning,
        critical,
    };
    match base.as_str() {
        "system" => m(
            "Windows 内核/系统进程（pid 4），承载内核态网络栈和驱动。",
            Some("不是普通应用，无法像应用一样结束；强行终止通常导致蓝屏。"),
            true,
        ),
        "[system process]" => m(
            "系统空闲/内核占位进程（pid 0），不是一个可结束的程序。",
            Some("不要尝试结束它。"),
            true,
        ),
        "smss.exe" => m(
            "Windows 会话管理器，负责创建用户会话。",
            Some("结束会导致登录会话/系统启动流程崩溃。"),
            true,
        ),
        "csrss.exe" => m(
            "客户端/服务器运行时，负责控制台、线程和图形子系统。",
            Some("结束通常直接蓝屏。"),
            true,
        ),
        "wininit.exe" => m(
            "Windows 初始化进程，启动 services.exe、lsass.exe 等核心组件。",
            Some("结束会导致系统核心服务链断裂。"),
            true,
        ),
        "services.exe" => m(
            "服务控制管理器（SCM），负责启动、停止和管理所有 Windows 服务。",
            Some("结束会让服务管理失效，系统极不稳定，通常需要重启。"),
            true,
        ),
        "lsass.exe" => m(
            "本地安全认证子系统，负责登录、密码策略和安全令牌。",
            Some("结束会立即触发系统重启（Windows 的保护机制）。"),
            true,
        ),
        "winlogon.exe" => m(
            "Windows 登录/注销与安全桌面管理。",
            Some("结束会中断当前登录会话。"),
            true,
        ),
        "svchost.exe" => m(
            "Windows 服务宿主：一个 svchost 进程通常同时承载多个系统服务（RPC、网络、更新、音频、时间同步等）。",
            Some("结束它会把它承载的所有服务一起中断，可能断网、掉音频、无法更新，严重时需要重启。具体服务名请在 services.msc 查看。"),
            true,
        ),
        "spoolsv.exe" => m(
            "打印后台处理程序，管理打印队列。",
            Some("结束会中断打印；不需要打印时也建议保持系统补丁更新。"),
            false,
        ),
        "explorer.exe" => m(
            "Windows 桌面外壳，负责任务栏、桌面和文件窗口。",
            Some("结束会关闭任务栏/桌面，系统通常会自动重启它。"),
            false,
        ),
        "msmpeng.exe" => m(
            "Microsoft Defender 反恶意软件服务。",
            Some("结束会降低实时防护，Windows 通常会自动重新拉起。"),
            false,
        ),
        "jhi_service.exe" => m(
            "Intel Dynamic Application Loader 服务，为部分 Intel 平台功能提供支持。",
            Some("结束可能影响依赖它的 Intel 管理/安全功能。"),
            false,
        ),
        "searchindexer.exe" => m(
            "Windows 搜索索引服务，为开始菜单和文件搜索建立索引。",
            Some("结束会暂停搜索索引更新。"),
            false,
        ),
        "audiodg.exe" => m(
            "Windows 音频设备图形隔离进程，负责音频处理。",
            Some("结束会短暂中断音频，系统会自动重启它。"),
            false,
        ),
        "dwm.exe" => m(
            "桌面窗口管理器，负责窗口合成和视觉效果。",
            Some("结束会黑屏/重启桌面合成。"),
            false,
        ),
        "runtimebroker.exe" => m(
            "UWP 应用权限代理，代为访问文件、摄像头等受保护资源。",
            None,
            false,
        ),
        "taskhostw.exe" => m("Windows 任务宿主，承载部分后台任务。", None, false),
        "sihost.exe" => m("Windows Shell 基础设施宿主。", None, false),
        "ctfmon.exe" => m("输入法/文本服务宿主。", None, false),
        "dllhost.exe" => m("COM+ 代理宿主，承载部分系统组件。", None, false),
        "conhost.exe" => m("控制台窗口宿主，为命令行程序提供终端窗口。", None, false),
        _ => match kind {
            AppKind::Service => m(
                "Windows 服务进程（Session 0）。具体服务名和描述可在 services.msc 中查看。",
                Some("结束它可能中断依赖该服务的系统功能。"),
                false,
            ),
            AppKind::System => m(
                "Windows 系统核心进程。",
                Some("结束它可能导致系统不稳定、蓝屏或重启。"),
                true,
            ),
            AppKind::App => m("", None, false),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn svchost_explains_shared_services() {
        let r = describe(r"C:\Windows\System32\svchost.exe", AppKind::Service);
        assert!(r.role.contains("服务宿主"));
        assert!(r.warning.unwrap_or("").contains("一起中断"));
        assert!(r.critical);
    }

    #[test]
    fn generic_service_still_gets_a_warning() {
        let r = describe(r"C:\Program Files\Vendor\agent.exe", AppKind::Service);
        assert!(r.role.contains("Session 0"));
        assert!(r.warning.is_some());
    }

    #[test]
    fn normal_app_has_no_noise() {
        let r = describe(r"C:\Program Files\Google\Chrome\chrome.exe", AppKind::App);
        assert!(r.role.is_empty());
        assert!(r.warning.is_none());
    }
}
