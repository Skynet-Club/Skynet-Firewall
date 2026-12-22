//! Desktop origins, work areas and Win32 calls are always in signed physical pixels.
//! Only dimensions and the prototype inset are converted from logical units.
use ::windows::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM},
    Graphics::Gdi::{
        GetMonitorInfoW, MonitorFromRect, MonitorFromWindow, HMONITOR, MONITORINFO,
        MONITOR_DEFAULTTONEAREST,
    },
    UI::{
        HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI},
        Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass},
        WindowsAndMessaging::*,
    },
};

fn fitted(work: RECT, origin: Option<(i32, i32)>, size: (i32, i32), dpi: u32) -> RECT {
    let w = size.0.min(work.right - work.left);
    let h = size.1.min(work.bottom - work.top);
    let inset = (18.0 * dpi as f64 / 96.0).round() as i32;
    let (x, y) = origin.unwrap_or((work.right - w - inset, work.bottom - h - inset));
    let x = x.clamp(work.left, work.right - w);
    let y = y.clamp(work.top, work.bottom - h);
    RECT {
        left: x,
        top: y,
        right: x + w,
        bottom: y + h,
    }
}

#[derive(Clone, Copy)]
struct Screen {
    id: HMONITOR,
    work: RECT,
    dpi: u32,
}
impl Screen {
    fn get(id: HMONITOR) -> Option<Self> {
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let (mut dpi, mut y) = (0, 0);
        unsafe {
            GetMonitorInfoW(id, &mut info).ok().ok()?;
            GetDpiForMonitor(id, MDT_EFFECTIVE_DPI, &mut dpi, &mut y).ok()?;
        }
        (dpi > 0 && info.rcWork.right > info.rcWork.left && info.rcWork.bottom > info.rcWork.top)
            .then_some(Self {
                id,
                work: info.rcWork,
                dpi,
            })
    }
    fn at(r: RECT) -> Option<Self> {
        Self::get(unsafe { MonitorFromRect(&r, MONITOR_DEFAULTTONEAREST) })
    }
    fn current(h: HWND) -> Option<Self> {
        Self::get(unsafe { MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST) })
    }
}

fn rect(h: HWND) -> Option<RECT> {
    let mut r = RECT::default();
    unsafe {
        GetWindowRect(h, &mut r).ok()?;
    }
    Some(r)
}
fn apply(h: HWND, r: RECT) {
    unsafe {
        let _ = SetWindowPos(
            h,
            None,
            r.left,
            r.top,
            r.right - r.left,
            r.bottom - r.top,
            SWP_NOACTIVATE | SWP_NOZORDER | SWP_NOOWNERZORDER,
        );
    }
}

// Installed only while the mini window exists. No timer, global hook or borrowed callback state.
unsafe extern "system" fn mini_event(
    h: HWND,
    msg: u32,
    w: WPARAM,
    l: LPARAM,
    id: usize,
    _: usize,
) -> LRESULT {
    if msg == WM_NCDESTROY {
        let _ = RemoveWindowSubclass(h, Some(mini_event), id);
    }
    let result = DefSubclassProc(h, msg, w, l);
    if matches!(msg, WM_DISPLAYCHANGE | WM_SETTINGCHANGE | WM_EXITSIZEMOVE)
        && !IsIconic(h).as_bool()
    {
        if let (Some(r), Some(s)) = (rect(h), Screen::current(h)) {
            let fit = fitted(
                s.work,
                Some((r.left, r.top)),
                (r.right - r.left, r.bottom - r.top),
                s.dpi,
            );
            if fit != r {
                apply(h, fit);
            }
        }
    }
    result
}

#[derive(Clone, Copy)]
struct Big {
    normal: RECT,
    dpi: u32,
    monitor: HMONITOR,
    maximized: bool,
}
#[derive(Clone, Copy)]
struct Target {
    rect: RECT,
    maximize: bool,
    mini: bool,
}

#[derive(Default)]
pub(crate) struct Placement {
    hwnd: Option<isize>,
    big: Option<Big>,
    mini: Option<RECT>,
    pending: Option<Target>,
}
impl Placement {
    pub(crate) fn bind(&mut self, hwnd: Option<isize>) {
        self.hwnd = hwnd;
    }
    fn hwnd(&self) -> Option<HWND> {
        Some(HWND(self.hwnd? as *mut _))
    }

    pub(crate) fn enter(&mut self, zoom: f32) -> Option<()> {
        let h = self.hwnd()?;
        let current = Screen::current(h)?;
        // If the main window moved to a different screen, keep the mini on that screen.
        // Otherwise keep the dragged mini's screen, including negative desktop coordinates.
        let saved = self.mini;
        let dest = if self.big.is_some_and(|b| b.monitor == current.id) {
            saved.and_then(Screen::at).unwrap_or(current)
        } else {
            current
        };
        let maximized = unsafe { IsZoomed(h).as_bool() };
        if maximized {
            unsafe {
                let _ = ShowWindow(h, SW_RESTORE);
            }
        }
        let normal = rect(h)?;
        self.big = Some(Big {
            normal,
            dpi: Screen::current(h)?.dpi,
            monitor: current.id,
            maximized,
        });
        let px = zoom * dest.dpi as f32 / 96.0;
        let size = (
            (crate::mini::W * px).round() as i32,
            (crate::mini::H * px).round() as i32,
        );
        self.pending = Some(Target {
            rect: fitted(dest.work, saved.map(|r| (r.left, r.top)), size, dest.dpi),
            maximize: false,
            mini: true,
        });
        Some(())
    }
    pub(crate) fn leave(&mut self) -> Option<()> {
        let h = self.hwnd()?;
        unsafe {
            let _ = RemoveWindowSubclass(h, Some(mini_event), 1);
        }
        // Native move loops need not produce an egui drag_stopped event.
        self.mini = self
            .pending
            .take()
            .filter(|t| t.mini)
            .map(|t| t.rect)
            .or_else(|| rect(h));
        let b = self.big?;
        let dest = Screen::at(b.normal)?;
        let scale = dest.dpi as f64 / b.dpi as f64;
        let r = b.normal;
        let size = (
            ((r.right - r.left) as f64 * scale).round() as i32,
            ((r.bottom - r.top) as f64 * scale).round() as i32,
        );
        self.pending = Some(Target {
            rect: fitted(dest.work, Some((r.left, r.top)), size, dest.dpi),
            maximize: b.maximized,
            mini: false,
        });
        Some(())
    }
    // Once, after winit has processed the old mode's size constraints. Moving across DPI
    // boundaries can synchronously apply WM_DPICHANGED's suggested rect; use our exact target.
    pub(crate) fn finish(&mut self) -> Option<bool> {
        let target = self.pending.take()?;
        let h = self.hwnd()?;
        apply(h, target.rect);
        if rect(h) != Some(target.rect) {
            apply(h, target.rect);
        }
        unsafe {
            if target.maximize {
                let _ = ShowWindow(h, SW_MAXIMIZE);
            }
            if target.mini {
                let _ = SetWindowSubclass(h, Some(mini_event), 1, 0);
            }
        }
        Some(target.mini)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_mini_uses_18_dip_on_a_negative_origin_monitor() {
        let work = RECT {
            left: -2400,
            top: -180,
            right: -60,
            bottom: 1290,
        };
        let r = fitted(work, None, (408, 198), 144);
        assert_eq!((r.left, r.top, r.right, r.bottom), (-495, 1065, -87, 1263));
    }

    #[test]
    fn remembered_drag_survives_and_disconnected_screen_is_clamped() {
        let work = RECT {
            left: 40,
            top: 60,
            right: 1640,
            bottom: 960,
        };
        let size = (272, 132);
        let dragged = fitted(work, Some((200, 345)), size, 96);
        assert_eq!((dragged.left, dragged.top), (200, 345));
        let clamped = fitted(work, Some((-1800, 2100)), size, 96);
        assert_eq!((clamped.left, clamped.bottom), (40, 960));
        assert_eq!(fitted(work, Some((100, 100)), (2000, 1100), 96), work);
    }
}
