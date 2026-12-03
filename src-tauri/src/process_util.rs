//! 进程查询 / 结束，以及编辑器 licensing client 的补丁状态判断。
//!
//! 从旧的 `patcher.rs` 里抽出来的少数仍然有用的部分：其余（补丁 / 还原 / asar 改写 /
//! ULF 生成）在「假 licensing client」方案下已全部废弃。
use std::path::{Path, PathBuf};

/// 编辑器 licensing client 旁边的备份文件名
fn backup_path(client_path: &Path) -> PathBuf {
    let mut p = client_path.to_path_buf();
    let name = p
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default();
    p.set_file_name(format!("{name}.bak"));
    p
}

/// `patched`（存在备份或旧版 macOS shim）/ `clean` / `not_found` / `unknown`
pub fn get_editor_client_status(client_path: &str) -> String {
    let path = Path::new(client_path);
    if !path.exists() {
        return "not_found".into();
    }
    if backup_path(path).exists() {
        return "patched".into();
    }
    #[cfg(target_os = "macos")]
    {
        if crate::fake_guard::macos_backup_path(path).exists() {
            return "patched".into();
        }
        if path
            .parent()
            .map(|d| d.join("Unity.Licensing.Client.real").exists())
            .unwrap_or(false)
        {
            return "patched".into();
        }
    }
    "clean".into()
}

pub fn check_process_running(name: &str) -> bool {
    #[cfg(target_os = "windows")]
    {
        use windows::Win32::Foundation::CloseHandle;
        use windows::Win32::System::Diagnostics::ToolHelp::{
            CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
        };

        unsafe {
            let snapshot = match CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) {
                Ok(h) => h,
                Err(_) => return false,
            };
            let mut entry = PROCESSENTRY32W {
                dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
                ..Default::default()
            };
            let mut found = false;
            if Process32FirstW(snapshot, &mut entry).is_ok() {
                loop {
                    let end = entry
                        .szExeFile
                        .iter()
                        .position(|&c| c == 0)
                        .unwrap_or(entry.szExeFile.len());
                    let exe_name = String::from_utf16_lossy(&entry.szExeFile[..end]);
                    if exe_name.eq_ignore_ascii_case(name) {
                        found = true;
                        break;
                    }
                    if Process32NextW(snapshot, &mut entry).is_err() {
                        break;
                    }
                }
            }
            let _ = CloseHandle(snapshot);
            found
        }
    }
    #[cfg(target_os = "macos")]
    {
        // 用 libproc 取完整可执行路径，避开 macOS pgrep -x 的 15 字符进程名截断限制
        crate::fake_service::process_exists_by_name(name)
    }
    #[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
    {
        std::process::Command::new("pgrep")
            .arg("-x")
            .arg(name)
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false)
    }
}

pub fn kill_process(name: &str) -> Result<(), String> {
    #[cfg(any(target_os = "windows", target_os = "macos"))]
    {
        crate::fake_service::kill_processes_by_name(name);
    }
    #[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
    {
        std::process::Command::new("pkill")
            .arg(name)
            .output()
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}
