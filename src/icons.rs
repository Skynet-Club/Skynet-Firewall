//! 图标加载与解码：内置 logo、以及从可执行文件提取真实进程图标。
//!
//! 从 `app.rs` 拆出，跟界面排版无关，只负责「把 PNG / exe 变成 egui 纹理能吃的像素」。

use egui::ColorImage;

/// 用 64×64 的 PNG 而不是 16×16：这块屏幕是 2 倍缩放，17px 的点位实际要 34 像素。
/// 图标本身是矢量，重新导出只要 `rsvg-convert -w 64 -h 64` 一条命令。
pub(crate) fn load_app_icon(ctx: &egui::Context) -> egui::TextureHandle {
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
/// 返回 RGBA；拿不到（文件不存在、无颜色位图）就返回 None，上层留空。
///
/// 取系统「小图标」（16 逻辑像素 × 当前 DPI：150% 下 24×24），和任务管理器进程列表里
/// 的图标同一来源、同一尺寸；列表里按 16×16 逻辑像素 1:1 画，不缩放所以不糊。
#[cfg(windows)]
pub(crate) fn extract_exe_icon(exe: &str) -> Option<ColorImage> {
    use std::mem::{size_of, zeroed};
    use windows::core::PCWSTR;
    use windows::Win32::Graphics::Gdi::{
        CreateCompatibleDC, DeleteDC, DeleteObject, GetDIBits, GetObjectW, BITMAP, BITMAPINFO,
        BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS,
    };
    use windows::Win32::Storage::FileSystem::FILE_FLAGS_AND_ATTRIBUTES;
    use windows::Win32::UI::Shell::{SHGetFileInfoW, SHFILEINFOW, SHGFI_ICON, SHGFI_SMALLICON};
    use windows::Win32::UI::WindowsAndMessaging::{DestroyIcon, GetIconInfo, ICONINFO};

    // Shell 图标缓存不是线程安全的：并发调用 SHGetFileInfoW 会间歇性返回空 hIcon
    // （实测多线程首次调用即失败）。列表只在 UI 线程串行取图标，这里再加一把锁，
    // 测试并行跑或以后做后台预取时都不会踩到。
    static ICON_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _guard = ICON_LOCK.lock().unwrap_or_else(|e| e.into_inner());

    let wide: Vec<u16> = exe.encode_utf16().chain(std::iter::once(0)).collect();
    let mut shfi: SHFILEINFOW = unsafe { zeroed() };
    let ret = unsafe {
        SHGetFileInfoW(
            PCWSTR(wide.as_ptr()),
            FILE_FLAGS_AND_ATTRIBUTES(0),
            Some(&mut shfi),
            size_of::<SHFILEINFOW>() as u32,
            SHGFI_ICON | SHGFI_SMALLICON,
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

    unsafe {
        let _ = DeleteDC(hdc);
        let _ = DeleteObject(info.hbmColor.into());
        let _ = DeleteObject(info.hbmMask.into());
        let _ = DestroyIcon(hicon);
    }

    // BGRA → RGBA。alpha 优先用 32bpp 位图自带的透明通道：只要出现 alpha==0 且存在
    // alpha!=0 的像素，就认为位图带真实透明通道（cmd.exe 这类图标的黑色主体才不会被抠空）；
    // 全 0 或全 255 说明没有 alpha 通道，才退回「黑色=透明」启发式。
    // 不能用 GetDIBits 的 AND mask：部分 exe 上它全 0，整个图标会变不透明黑底。
    let has_alpha = color.as_chunks::<4>().0.iter().any(|p| p[3] == 0)
        && color.as_chunks::<4>().0.iter().any(|p| p[3] != 0);
    let mut rgba = vec![0u8; (w * h * 4) as usize];
    for y in 0..h as usize {
        for x in 0..w as usize {
            let src = (y * w as usize + x) * 4;
            let dst = (y * w as usize + x) * 4;
            rgba[dst] = color[src + 2]; // R
            rgba[dst + 1] = color[src + 1]; // G
            rgba[dst + 2] = color[src]; // B
            let is_black = color[src] == 0 && color[src + 1] == 0 && color[src + 2] == 0;
            rgba[dst + 3] = if has_alpha {
                color[src + 3]
            } else if is_black {
                0
            } else {
                255
            };
        }
    }
    Some(egui::ColorImage::from_rgba_unmultiplied(
        [w as usize, h as usize],
        &rgba,
    ))
}

#[cfg(not(windows))]
pub(crate) fn extract_exe_icon(_exe: &str) -> Option<ColorImage> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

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
        assert_eq!(w, h, "图标应为正方形");
        // 小图标：16 逻辑像素 × 当前 DPI（100% 16、150% 24、200% 32）。取大图标会到 48。
        assert!(
            (16..=32).contains(&w),
            "应为系统小图标（16 逻辑像素 × DPI），实际 {w}x{h}"
        );
        let opaque = img.pixels.iter().any(|p| p.a() > 0);
        assert!(opaque, "图标全透明，遮罩合并可能错了");

        // 不存在的路径返回 None，且不 panic
        assert!(extract_exe_icon("C:\\does\\not\\exist\\no-such.exe").is_none());
    }

    /// cmd.exe 的图标是黑色控制台窗口。曾经的「黑色=透明」启发式会把它的主体抠成透明；
    /// 32bpp 位图自带 alpha 时应保留不透明黑色像素。
    #[cfg(windows)]
    #[test]
    fn extract_exe_icon_uses_bitmap_alpha_and_keeps_opaque_black() {
        let img = extract_exe_icon("C:\\Windows\\System32\\cmd.exe").expect("cmd.exe 图标");
        let black_opaque = img
            .pixels
            .iter()
            .filter(|p| p.a() > 0 && p.r() == 0 && p.g() == 0 && p.b() == 0)
            .count();
        assert!(
            black_opaque > 0,
            "有 alpha 通道时不应把不透明黑色当透明抠掉"
        );
        // 仍要有真正的透明区域（图标四角不是满铺方块）
        assert!(img.pixels.iter().any(|p| p.a() == 0), "图标应有透明区域");
    }
}
