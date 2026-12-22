//! 托盘图标（Windows）。
//!
//! 走 tray-icon（底层是 Shell_NotifyIcon），菜单事件由 winit 的消息循环喂进来。
//! 对界面暴露的接口：`start` / `shutdown_tray` / `claim_single_instance` / `take_wake`。

use std::sync::mpsc::Receiver;

/// 托盘菜单能触发的事
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayCmd {
    /// 把窗口叫回来
    Show,
    /// 真退出（不是收到托盘）
    Quit,
}

/// 托盘句柄。界面把它存在 `Sentinel` 里，而不是放进全局静态：
/// `TrayIcon` 内部是 `Rc`，不是 `Send`，只能留在创建它的主线程
/// （也就是 eframe App 里）。
pub struct Tray {
    rx: Option<Receiver<TrayCmd>>,
    /// 图标必须被持有到退出；它只是“拿着”，不会直接读字段。
    #[allow(dead_code)]
    icon: Option<tray_icon::TrayIcon>,
}

impl Tray {
    /// 托盘菜单发命令的通道。None = 没有托盘（界面关窗口即退出）。
    pub fn receiver(&self) -> Option<&Receiver<TrayCmd>> {
        self.rx.as_ref()
    }

    /// 测试用：只包一条命令通道，不建真托盘。
    #[cfg(test)]
    pub(crate) fn for_test(rx: Receiver<TrayCmd>) -> Self {
        Self {
            rx: Some(rx),
            icon: None,
        }
    }
}

// ============================================================================
// Windows：tray-icon（Shell_NotifyIcon）
// ============================================================================

mod windows {
    use crate::i18n::tr;
    use super::{Tray, TrayCmd};
    use std::sync::mpsc::channel;
    use std::sync::Mutex;

    use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
    use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};

    /// 单实例互斥体。进程存活期间必须一直持有，否则锁一放第二个实例就能起来。
    static MUTEX_HANDLE: Mutex<Option<isize>> = Mutex::new(None);
    /// 唤醒事件：第二个实例 SetEvent，第一个实例在 take_wake 里 Wait(0) 收。
    static WAKE_EVENT: Mutex<Option<isize>> = Mutex::new(None);
    /// 唤醒线程已经收到事件，等界面下一帧来取。
    static WAKE_PENDING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

    /// UTF-16 + 结尾 NUL，供 Win32 的 `*W` API 用。
    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    /// 把内置 PNG 解成 tray-icon 要的 RGBA。64×64 交给 Shell_NotifyIcon 自己缩放。
    fn load_icon() -> Option<Icon> {
        const PNG: &[u8] = include_bytes!("../assets/icon-64.png");
        let mut decoder = png::Decoder::new(PNG);
        decoder.set_transformations(
            png::Transformations::normalize_to_color8() | png::Transformations::ALPHA,
        );
        let mut reader = decoder.read_info().ok()?;
        let mut buf = vec![0; reader.output_buffer_size()];
        reader.next_frame(&mut buf).ok()?;
        let (w, h) = (reader.info().width, reader.info().height);
        Icon::from_rgba(buf, w, h).ok()
    }

    pub fn start(ctx: egui::Context) -> Option<Tray> {
        // 第二个实例只能 SetEvent，不能跨进程叫醒 egui；这里专门等事件并还原窗口。
        spawn_wake_listener(ctx.clone());
        let (tx, rx) = channel();
        let icon = load_icon()?;

        let menu = Menu::new();
        let show = MenuItem::new(tr("显示窗口", "Show window"), true, None);
        let quit = MenuItem::new(tr("退出", "Exit"), true, None);
        menu.append(&show).ok()?;
        menu.append(&PredefinedMenuItem::separator()).ok()?;
        menu.append(&quit).ok()?;

        let tray = TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            .with_tooltip(tr("天网哨兵", "Skynet Firewall"))
            .with_icon(icon)
            .build();

        match tray {
            Ok(tray_icon) => {
                let show_id = show.id().clone();
                let quit_id = quit.id().clone();

                // 菜单 / 点击事件由 winit 的消息循环推进；这里只做转发，
                // 并且跟 ksni 版一样自己 request_repaint 叫醒界面。
                std::thread::spawn(move || loop {
                    let mut woke = false;
                    while let Ok(event) = MenuEvent::receiver().try_recv() {
                        if event.id() == &show_id {
                            let _ = tx.send(TrayCmd::Show);
                            restore_main_window();
                            woke = true;
                        } else if event.id() == &quit_id {
                            let _ = tx.send(TrayCmd::Quit);
                            woke = true;
                        }
                    }
                    while let Ok(event) = TrayIconEvent::receiver().try_recv() {
                        if let TrayIconEvent::Click {
                            button: MouseButton::Left,
                            button_state: MouseButtonState::Up,
                            ..
                        } = event
                        {
                            let _ = tx.send(TrayCmd::Show);
                            restore_main_window();
                            woke = true;
                        }
                    }
                    if woke {
                        ctx.request_repaint();
                    }
                    std::thread::sleep(std::time::Duration::from_millis(50));
                });

                Some(Tray {
                    rx: Some(rx),
                    icon: Some(tray_icon),
                })
            }
            Err(e) => {
                eprintln!("{}", crate::tfmt!("托盘起不来（{e}），关窗口将直接退出", "Tray failed to start ({e}); closing the window will exit"));
                None
            }
        }
    }

    /// Windows 的图标生命周期由 `Tray` 句柄的 drop 管理，这里不需要额外动作。
    pub fn shutdown_tray() {}

    /// Windows 没有 SIGUSR1；唤醒走命名事件，由 `take_wake` 轮询。
    pub fn install_wake_signal() {}

    /// 这一帧有没有收到第二个实例的唤醒。
    pub fn take_wake() -> bool {
        WAKE_PENDING.swap(false, std::sync::atomic::Ordering::AcqRel)
    }

    /// 等命名事件。第二个实例 SetEvent 时，窗口可能正最小化，
    /// egui 不会自己重绘；这里直接让 Windows 还原窗口，再补一次重绘。
    fn spawn_wake_listener(ctx: egui::Context) {
        use windows_sys::Win32::Foundation::WAIT_OBJECT_0;
        use windows_sys::Win32::System::Threading::{ResetEvent, WaitForSingleObject};

        std::thread::spawn(move || loop {
            let h = match WAKE_EVENT.lock().ok().and_then(|g| *g) {
                Some(h) => h,
                None => return,
            };
            if unsafe { WaitForSingleObject(h as _, u32::MAX) } != WAIT_OBJECT_0 {
                return;
            }
            unsafe { ResetEvent(h as _) };
            restore_main_window();
            WAKE_PENDING.store(true, std::sync::atomic::Ordering::Release);
            ctx.request_repaint();
        });
    }

    /// 最小化时 winit 可能收不到重绘，托盘菜单和第二个实例都靠这里把窗口拉回来。
    fn restore_main_window() {
        use windows::core::PCWSTR;
        use windows::Win32::UI::WindowsAndMessaging::{
            FindWindowW, IsIconic, IsWindowVisible, SetForegroundWindow, ShowWindow, SW_RESTORE,
        };

        let title = wide(crate::app_title());
        if let Ok(hwnd) = unsafe { FindWindowW(PCWSTR::null(), PCWSTR(title.as_ptr())) } {
            unsafe {
                // 已经正常显示时只提到前台；不要对最大化窗口做 SW_RESTORE。
                if IsIconic(hwnd).as_bool() || !IsWindowVisible(hwnd).as_bool() {
                    let _ = ShowWindow(hwnd, SW_RESTORE);
                }
                let _ = SetForegroundWindow(hwnd);
            }
        }
    }

    /// 单实例：命名互斥体探活，已存在就 SetEvent 叫醒旧实例并返回 false。
    pub fn claim_single_instance() -> bool {
        use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS};
        use windows_sys::Win32::System::Threading::{
            CreateEventW, CreateMutexW, OpenEventW, SetEvent, EVENT_MODIFY_STATE,
        };

        let mutex_name = wide("Local\\skynet-firewall.single-instance");
        let mutex = unsafe { CreateMutexW(std::ptr::null(), 0, mutex_name.as_ptr()) };
        if mutex.is_null() {
            // 建锁失败就放行：宁可起两个实例，也不能让界面起不来。
            return true;
        }

        let already = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
        if already {
            unsafe { CloseHandle(mutex) };
            let ev_name = wide("Local\\skynet-firewall.wake");
            let ev = unsafe { OpenEventW(EVENT_MODIFY_STATE, 0, ev_name.as_ptr()) };
            if !ev.is_null() {
                unsafe { SetEvent(ev) };
                unsafe { CloseHandle(ev) };
            }
            return false;
        }

        if let Ok(mut g) = MUTEX_HANDLE.lock() {
            *g = Some(mutex as isize);
        }
        let ev_name = wide("Local\\skynet-firewall.wake");
        let ev = unsafe { CreateEventW(std::ptr::null(), 0, 0, ev_name.as_ptr()) };
        if !ev.is_null() {
            if let Ok(mut g) = WAKE_EVENT.lock() {
                *g = Some(ev as isize);
            }
        }
        true
    }

    /// 退出时关掉互斥体与事件句柄（进程退出时 OS 也会兜底回收）。
    pub fn release_single_instance() {
        use windows_sys::Win32::Foundation::CloseHandle;

        if let Ok(mut g) = WAKE_EVENT.lock() {
            if let Some(h) = g.take() {
                unsafe { CloseHandle(h as _) };
            }
        }
        if let Ok(mut g) = MUTEX_HANDLE.lock() {
            if let Some(h) = g.take() {
                unsafe { CloseHandle(h as _) };
            }
        }
    }
}

pub use windows::{
    claim_single_instance, install_wake_signal, release_single_instance, shutdown_tray, start,
    take_wake,
};
