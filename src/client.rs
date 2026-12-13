//! GUI → 服务 的命名管道客户端。
//!
//! 协议与原来的 stdin/stdout 完全一致：服务每秒写一行 JSON 快照，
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
pub fn connect() -> Result<Link, String> {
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
    .map_err(|e| format!("连不上服务（{}）：{e}", PIPE_NAME))?;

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
        format!("复制管道句柄失败：{e}")
    })?;

    // 读端拿走原句柄，写端拿复制出来的句柄。
    let reader = unsafe { File::from_raw_handle(handle.0) };
    let writer = unsafe { File::from_raw_handle(write_raw.0) };

    let (tx, rx) = channel();
    std::thread::spawn(move || {
        let reader = BufReader::new(reader);
        for line in reader.lines() {
            match line {
                Ok(l) => {
                    if tx.send(l).is_err() {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
    });

    Ok(Link { writer, rx })
}

pub fn send(writer: &mut File, cmd: &Cmd) -> Result<(), String> {
    let line = serde_json::to_string(cmd).map_err(|e| e.to_string())?;
    writeln!(writer, "{line}").map_err(|e| format!("给服务发命令失败：{e}"))?;
    writer.flush().map_err(|e| e.to_string())
}
