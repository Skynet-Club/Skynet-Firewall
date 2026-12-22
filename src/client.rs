//! GUI → 服务 的命名管道客户端。
//!
//! 协议与原来的 stdin/stdout 完全一致：服务每次采样写一行 JSON 快照，
//! GUI 写一行 JSON 命令。GUI 不再自己起提权进程。

use crate::model::Cmd;
use std::fs::File;
use std::io::{BufRead, BufReader, Write};
use std::os::windows::io::FromRawHandle;
use std::sync::mpsc::{channel, Receiver};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{
    DuplicateHandle, DUPLICATE_SAME_ACCESS, GENERIC_READ, GENERIC_WRITE, HANDLE,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_NONE, OPEN_EXISTING,
};
use windows::Win32::System::Threading::GetCurrentProcess;

pub const PIPE_NAME: &str = r"\\.\pipe\skynet-firewall";

pub struct Link {
    /// 用于写命令。读的句柄已经交给读线程。
    pub writer: File,
    pub rx: Receiver<String>,
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// 连服务。服务没安装/没启动时返回错误，调用方按退避重试。
pub fn connect(wake: impl Fn() + Send + 'static) -> Result<Link, String> {
    let name = wide(PIPE_NAME);
    let handle = unsafe {
        CreateFileW(
            PCWSTR(name.as_ptr()),
            GENERIC_READ.0 | GENERIC_WRITE.0,
            FILE_SHARE_NONE,
            None,
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            None,
        )
    }
    .map_err(|e| crate::tfmt!("连不上服务（{}）：{e}", "Cannot reach service ({}): {e}", PIPE_NAME))?;

    let mut write_raw = HANDLE::default();
    unsafe {
        DuplicateHandle(
            GetCurrentProcess(),
            handle,
            GetCurrentProcess(),
            &mut write_raw,
            0,
            false,
            DUPLICATE_SAME_ACCESS,
        )
    }
    .map_err(|e| {
        // 原句柄归读端所有；这里失败就都关掉。
        let _ = unsafe { windows::Win32::Foundation::CloseHandle(handle) };
        crate::tfmt!("复制管道句柄失败：{e}", "Failed to duplicate pipe handle: {e}")
    })?;

    // 读端拿走原句柄，写端拿复制出来的句柄。
    let reader = unsafe { File::from_raw_handle(handle.0) };
    let writer = unsafe { File::from_raw_handle(write_raw.0) };

    Ok(Link {
        writer,
        rx: read_snapshots(BufReader::new(reader), wake),
    })
}

fn read_snapshots(
    reader: impl BufRead + Send + 'static,
    wake: impl Fn() + Send + 'static,
) -> Receiver<String> {
    let (tx, rx) = channel();
    std::thread::spawn(move || {
        for line in reader.lines() {
            match line {
                Ok(l) => {
                    if tx.send(l).is_err() {
                        return;
                    }
                    wake();
                }
                Err(_) => break,
            }
        }
        // 先关闭发送端：若 UI 立即醒来，也能看到 Disconnected，而不是 Empty。
        drop(tx);
        wake();
    });

    rx
}

pub fn send(writer: &mut File, cmd: &Cmd) -> Result<(), String> {
    let line = serde_json::to_string(cmd).map_err(|e| e.to_string())?;
    writeln!(writer, "{line}").map_err(|e| crate::tfmt!("给服务发命令失败：{e}", "Failed to send command to service: {e}"))?;
    writer.flush().map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{io::Cursor, sync::mpsc::TryRecvError, time::Duration};

    #[test]
    fn reader_wakes_for_each_line_and_disconnect() {
        let (wakes, wake_rx) = channel();
        let rx = read_snapshots(Cursor::new(b"first\nsecond\n"), move || {
            let _ = wakes.send(());
        });
        for expected in ["first", "second"] {
            wake_rx
                .recv_timeout(Duration::from_secs(2))
                .expect("快照入队应唤醒 GUI");
            assert_eq!(rx.try_recv().unwrap(), expected);
        }
        wake_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("断线应唤醒 GUI");
        assert_eq!(rx.try_recv(), Err(TryRecvError::Disconnected));
    }
}
