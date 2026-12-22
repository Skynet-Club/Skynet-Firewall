//! 进程 / 服务说明。
//!
//! 列表里混着用户应用、Windows 服务和系统核心进程。对 svchost 这类宿主，
//! 只写“服务”不够——用户不知道结束它会牵连什么。这里给常见系统进程一句
//! 作用说明和风险提示，详情卡直接展示。

use crate::i18n::tr;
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
            tr("Windows 内核/系统进程（pid 4），承载内核态网络栈和驱动。", "Windows kernel/system process (pid 4) hosting the kernel network stack and drivers."),
            Some(tr("不是普通应用，无法像应用一样结束；强行终止通常导致蓝屏。", "Not a normal app; it cannot be ended like an app — terminating it usually causes a blue screen.")),
            true,
        ),
        "[system process]" => m(
            tr("系统空闲/内核占位进程（pid 0），不是一个可结束的程序。", "System idle/kernel placeholder process (pid 0); not a process you can end."),
            Some(tr("不要尝试结束它。", "Do not try to end it.")),
            true,
        ),
        "smss.exe" => m(
            tr("Windows 会话管理器，负责创建用户会话。", "Windows Session Manager, creates user sessions."),
            Some(tr("结束会导致登录会话/系统启动流程崩溃。", "Ending it breaks the logon session / system startup flow.")),
            true,
        ),
        "csrss.exe" => m(
            tr("客户端/服务器运行时，负责控制台、线程和图形子系统。", "Client/server runtime for the console, threads and graphics subsystem."),
            Some(tr("结束通常直接蓝屏。", "Ending it usually blue-screens immediately.")),
            true,
        ),
        "wininit.exe" => m(
            tr("Windows 初始化进程，启动 services.exe、lsass.exe 等核心组件。", "Windows initialization process that starts core components such as services.exe and lsass.exe."),
            Some(tr("结束会导致系统核心服务链断裂。", "Ending it breaks the core service chain.")),
            true,
        ),
        "services.exe" => m(
            tr("服务控制管理器（SCM），负责启动、停止和管理所有 Windows 服务。", "Service Control Manager (SCM) that starts, stops and manages all Windows services."),
            Some(tr("结束会让服务管理失效，系统极不稳定，通常需要重启。", "Ending it disables service management; the system becomes unstable and usually needs a reboot.")),
            true,
        ),
        "lsass.exe" => m(
            tr("本地安全认证子系统，负责登录、密码策略和安全令牌。", "Local Security Authority: logon, password policy and security tokens."),
            Some(tr("结束会立即触发系统重启（Windows 的保护机制）。", "Ending it triggers an immediate reboot (Windows protection).")),
            true,
        ),
        "winlogon.exe" => m(
            tr("Windows 登录/注销与安全桌面管理。", "Windows logon/logoff and secure desktop management."),
            Some(tr("结束会中断当前登录会话。", "Ending it interrupts the current logon session.")),
            true,
        ),
        "svchost.exe" => m(
            tr("Windows 服务宿主：一个 svchost 进程通常同时承载多个系统服务（RPC、网络、更新、音频、时间同步等）。", "Windows service host: one svchost process usually hosts several system services (RPC, network, updates, audio, time sync, ...)."),
            Some(tr("结束它会把它承载的所有服务一起中断，可能断网、掉音频、无法更新，严重时需要重启。具体服务名请在 services.msc 查看。", "Ending it stops every service it hosts: you may lose network/audio/updates and may need a reboot. See services.msc for the exact service names.")),
            true,
        ),
        "spoolsv.exe" => m(
            tr("打印后台处理程序，管理打印队列。", "Print spooler, manages the print queue."),
            Some(tr("结束会中断打印；不需要打印时也建议保持系统补丁更新。", "Ending it interrupts printing; keep Windows patched even if you do not print.")),
            false,
        ),
        "explorer.exe" => m(
            tr("Windows 桌面外壳，负责任务栏、桌面和文件窗口。", "Windows desktop shell: taskbar, desktop and file windows."),
            Some(tr("结束会关闭任务栏/桌面，系统通常会自动重启它。", "Ending it closes the taskbar/desktop; Windows usually restarts it automatically.")),
            false,
        ),
        "msmpeng.exe" => m(
            tr("Microsoft Defender 反恶意软件服务。", "Microsoft Defender antimalware service."),
            Some(tr("结束会降低实时防护，Windows 通常会自动重新拉起。", "Ending it weakens real-time protection; Windows usually restarts it.")),
            false,
        ),
        "jhi_service.exe" => m(
            tr("Intel Dynamic Application Loader 服务，为部分 Intel 平台功能提供支持。", "Intel Dynamic Application Loader service backing some Intel platform features."),
            Some(tr("结束可能影响依赖它的 Intel 管理/安全功能。", "Ending it may affect Intel management/security features that depend on it.")),
            false,
        ),
        "searchindexer.exe" => m(
            tr("Windows 搜索索引服务，为开始菜单和文件搜索建立索引。", "Windows Search indexer for Start menu and file search."),
            Some(tr("结束会暂停搜索索引更新。", "Ending it pauses search index updates.")),
            false,
        ),
        "audiodg.exe" => m(
            tr("Windows 音频设备图形隔离进程，负责音频处理。", "Windows audio device graph isolation process for audio processing."),
            Some(tr("结束会短暂中断音频，系统会自动重启它。", "Ending it briefly interrupts audio; Windows restarts it automatically.")),
            false,
        ),
        "dwm.exe" => m(
            tr("桌面窗口管理器，负责窗口合成和视觉效果。", "Desktop Window Manager: window composition and visual effects."),
            Some(tr("结束会黑屏/重启桌面合成。", "Ending it blanks the screen / restarts composition.")),
            false,
        ),
        "runtimebroker.exe" => m(
            tr("UWP 应用权限代理，代为访问文件、摄像头等受保护资源。", "UWP app permission broker for protected resources such as files and the camera."),
            None,
            false,
        ),
        "taskhostw.exe" => m(tr("Windows 任务宿主，承载部分后台任务。", "Windows task host for some background tasks."), None, false),
        "sihost.exe" => m(tr("Windows Shell 基础设施宿主。", "Windows Shell infrastructure host."), None, false),
        "ctfmon.exe" => m(tr("输入法/文本服务宿主。", "Input method / text service host."), None, false),
        "dllhost.exe" => m(tr("COM+ 代理宿主，承载部分系统组件。", "COM+ surrogate host for some system components."), None, false),
        "conhost.exe" => m(tr("控制台窗口宿主，为命令行程序提供终端窗口。", "Console window host providing terminal windows for console programs."), None, false),
        _ => match kind {
            AppKind::Service => m(
                tr("Windows 服务进程（Session 0）。具体服务名和描述可在 services.msc 中查看。", "Windows service process (Session 0). See services.msc for service names and descriptions."),
                Some(tr("结束它可能中断依赖该服务的系统功能。", "Ending it may interrupt system features that depend on this service.")),
                false,
            ),
            AppKind::System => m(
                tr("Windows 系统核心进程。", "Core Windows system process."),
                Some(tr("结束它可能导致系统不稳定、蓝屏或重启。", "Ending it may cause instability, a blue screen or a reboot.")),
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
