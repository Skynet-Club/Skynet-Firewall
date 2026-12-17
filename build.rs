//! 把图标和版本信息编译进 exe。
//!
//! 运行时的窗口/托盘图标只是画出来的；资源管理器、任务栏固定项和开始菜单
//! 快捷方式看的是 PE 里的 ICON 资源。没有这一步，exe 在资源管理器里就是
//! 一张默认白纸图标。

fn main() {
    println!("cargo:rerun-if-changed=assets/skynet.ico");
    println!("cargo:rerun-if-env-changed=CARGO_PKG_VERSION");

    let mut res = winresource::WindowsResource::new();
    res.set_icon("assets/skynet.ico");
    res.set("ProductName", "天网哨兵");
    res.set("FileDescription", "天网哨兵 · 联网进程观测与按应用拦截");
    res.set("CompanyName", "Skynet.Club");
    res.set("LegalCopyright", "Copyright © Skynet.Club");
    res.compile().expect("编译 Windows 图标资源失败");
}
