use serde::Serialize;
use tauri::command;
use tauri::AppHandle;

use crate::app_config;
use crate::fake_guard;
use crate::hub_config;
use crate::process_util;
use crate::scanner;
use crate::updater;

#[cfg(target_os = "windows")]
use std::os::windows::process::CommandExt;

#[derive(Serialize)]
pub struct EditorInfo {
    pub version: String,
    pub path: String,
    pub dll_path: String,
    pub dll_status: String,
    pub product_name: String,
    pub architecture: String,
}

/// 前端用于按平台选择进程名 / 文案
#[command]
pub fn get_platform() -> String {
    if cfg!(target_os = "macos") {
        "macos".into()
    } else if cfg!(target_os = "windows") {
        "windows".into()
    } else {
        "linux".into()
    }
}

/// 扫描到的编辑器（"还原所有补丁" 等场景展示用）
#[command]
pub fn scan_unity_editors() -> Vec<EditorInfo> {
    scanner::scan_installed_editors()
}

// ---------------------------------------------------------------------------
// 假 licensing client —— 当前唯一方案
// ---------------------------------------------------------------------------

/// 状态：not_installed / stopped / running
#[command]
pub fn get_fake_guard_status() -> String {
    fake_guard::status()
}

// 下面这几个都会调 PowerShell 并 sleep，必须走 spawn_blocking：
// Tauri 的同步 command 在主线程执行，阻塞会让窗口变成"未响应"（卡在"处理中…"）。

#[command]
pub async fn install_fake_guard() -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(fake_guard::install)
        .await
        .map_err(|e| format!("安装任务失败: {e}"))?
}

#[command]
pub async fn uninstall_fake_guard() -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(fake_guard::uninstall)
        .await
        .map_err(|e| format!("卸载任务失败: {e}"))?
}

/// 老版本升级体检：返回 JSON { flags: [...], patchedEditors: [...] }
#[command]
pub fn detect_legacy_upgrade() -> String {
    fake_guard::legacy_report()
}

/// 还原所有被补丁过的编辑器 licensing client
#[command]
pub async fn restore_all_editors() -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(fake_guard::restore_all_editors)
        .await
        .map_err(|e| format!("还原任务失败: {e}"))?
}

/// 清理老方案残留目录（补丁 client 副本、旧守卫脚本、旧 lock/pid）
#[command]
pub async fn cleanup_legacy_files() -> Vec<String> {
    tauri::async_runtime::spawn_blocking(fake_guard::cleanup_legacy_files)
        .await
        .unwrap_or_default()
}

#[command]
pub fn is_hub4_installed() -> bool {
    fake_guard::is_hub4()
}

// ---------------------------------------------------------------------------
// Hub 行为开关（与许可无关）：免登录 / 禁用自动更新
// ---------------------------------------------------------------------------

/// `patched` / `partial` / `original` / `not_found` / `unknown`
#[command]
pub fn get_hub_config_status() -> String {
    hub_config::status()
}

/// 当前开关值：(免登录, 禁用自动更新)
#[command]
pub fn get_hub_config_flags() -> (bool, bool) {
    hub_config::read_flags().unwrap_or((false, false))
}

#[command]
pub fn apply_hub_config(disable_signin: bool, disable_update: bool) -> Result<String, String> {
    hub_config::set_flags(disable_signin, disable_update)
}

// ---------------------------------------------------------------------------
// 进程 / 启动
// ---------------------------------------------------------------------------

#[command]
pub fn check_process(name: String) -> bool {
    process_util::check_process_running(&name)
}

#[command]
pub fn kill_process(name: String) -> Result<(), String> {
    process_util::kill_process(&name)
}

#[command]
pub fn launch_hub() -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        let app = scanner::hub_install_dir();
        if !app.exists() {
            return Err("Unity Hub.app not found".into());
        }
        std::process::Command::new("open")
            .arg(&app)
            .spawn()
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    #[cfg(target_os = "windows")]
    {
        let exe = scanner::hub_install_dir().join("Unity Hub.exe");
        if !exe.exists() {
            return Err(format!("Unity Hub.exe not found: {}", exe.display()));
        }
        // 4.x 是 MSIX 包，直接起 exe 会丢包身份；优先走 AppsFolder
        let info = std::fs::read_to_string(scanner::hub_app_data().join("hubInfo.json")).unwrap_or_default();
        let is_packaged = info.contains("WindowsApps");
        if is_packaged {
            std::process::Command::new("explorer.exe")
                .arg("shell:AppsFolder\\UnityTechnologies.UnityHub_2vrhnee42bhxm!UnityHub")
                .creation_flags(0x0800_0000)
                .spawn()
                .map_err(|e| e.to_string())?;
        } else {
            std::process::Command::new(&exe)
                .creation_flags(0x0800_0000)
                .spawn()
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    #[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
    {
        Err("unsupported platform".into())
    }
}

#[command]
pub fn open_browser(url: String) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    {
        std::process::Command::new("cmd")
            .args(["/c", "start", "", &url])
            .creation_flags(0x0800_0000)
            .spawn()
            .map_err(|e| e.to_string())?;
    }
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open").arg(&url).spawn().map_err(|e| e.to_string())?;
    }
    #[cfg(target_os = "linux")]
    {
        std::process::Command::new("xdg-open").arg(&url).spawn().map_err(|e| e.to_string())?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// 管理员
// ---------------------------------------------------------------------------

#[command]
pub fn check_admin() -> bool {
    #[cfg(target_os = "windows")]
    {
        use windows::Win32::Security::{GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY};
        use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

        unsafe {
            let mut token_handle = Default::default();
            if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token_handle).is_ok() {
                let mut elevation: TOKEN_ELEVATION = Default::default();
                let mut return_length = 0u32;
                if GetTokenInformation(
                    token_handle,
                    TokenElevation,
                    Some(&mut elevation as *mut _ as *mut _),
                    std::mem::size_of::<TOKEN_ELEVATION>() as u32,
                    &mut return_length,
                )
                .is_ok()
                {
                    return elevation.TokenIsElevated != 0;
                }
            }
            false
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        unsafe { libc::geteuid() == 0 }
    }
}

#[command]
pub fn relaunch_as_admin() -> Result<(), String> {
    #[cfg(target_os = "windows")]
    {
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        std::process::Command::new("powershell")
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-ExecutionPolicy",
                "Bypass",
                "-Command",
                "Start-Process -FilePath $args[0] -Verb RunAs",
            ])
            .arg(exe.to_string_lossy().to_string())
            .creation_flags(0x0800_0000)
            .spawn()
            .map_err(|e| e.to_string())?;
        Ok(())
    }
    #[cfg(not(target_os = "windows"))]
    {
        Err("elevation not supported on this platform".into())
    }
}

// ---------------------------------------------------------------------------
// Hub 路径
// ---------------------------------------------------------------------------

#[command]
pub fn get_hub_path() -> String {
    scanner::hub_install_dir().to_string_lossy().to_string()
}

/// 检查 Unity Hub 是否存在于当前配置或默认安装位置（`found` / `not_found`）
#[command]
pub fn get_hub_install_status() -> String {
    if scanner::hub_install_dir().exists() {
        "found".into()
    } else {
        "not_found".into()
    }
}

#[command]
pub async fn select_hub_path(app: tauri::AppHandle) -> Result<String, String> {
    use tauri_plugin_dialog::{DialogExt, FilePath};

    #[cfg(target_os = "macos")]
    let picked = {
        let folder = app
            .dialog()
            .file()
            .set_title("Select Unity Hub.app")
            .blocking_pick_folder()
            .ok_or("No folder selected")?;
        match folder {
            FilePath::Path(p) => p,
            _ => return Err("Invalid file path".into()),
        }
    };
    #[cfg(not(target_os = "macos"))]
    let picked = {
        let file = app
            .dialog()
            .file()
            .add_filter("Unity Hub", &["exe"])
            .set_title("Select Unity Hub.exe")
            .blocking_pick_file()
            .ok_or("No file selected")?;
        match file {
            FilePath::Path(p) => p,
            _ => return Err("Invalid file path".into()),
        }
    };

    #[cfg(target_os = "macos")]
    {
        let install_dir = if picked.extension().map(|e| e == "app").unwrap_or(false) {
            picked
        } else {
            let nested = picked.join("Unity Hub.app");
            if nested.exists() {
                nested
            } else {
                picked
            }
        };
        app_config::set_hub_install_path(&install_dir.to_string_lossy())?;
        Ok(install_dir.to_string_lossy().to_string())
    }

    #[cfg(not(target_os = "macos"))]
    {
        let exe_name = picked
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();
        if !exe_name.eq_ignore_ascii_case("Unity Hub.exe") {
            return Err("Please select Unity Hub.exe".into());
        }
        let install_dir = picked.parent().ok_or("Cannot get install directory")?;
        app_config::set_hub_install_path(&install_dir.to_string_lossy())?;
        Ok(install_dir.to_string_lossy().to_string())
    }
}

#[command]
pub fn reset_hub_path() -> Result<(), String> {
    app_config::reset_hub_install_path()
}

// ---------------------------------------------------------------------------
// 编辑器扫描路径
// ---------------------------------------------------------------------------

#[command]
pub fn get_editor_scan_paths() -> Vec<String> {
    app_config::get_editor_scan_paths()
}

#[command]
pub async fn add_editor_scan_path(app: tauri::AppHandle) -> Result<String, String> {
    use tauri_plugin_dialog::{DialogExt, FilePath};

    let folder = app
        .dialog()
        .file()
        .set_title("Select Unity Editor Directory")
        .blocking_pick_folder()
        .ok_or("No folder selected")?;

    let path = match folder {
        FilePath::Path(p) => p,
        _ => return Err("Invalid path".into()),
    };

    let path_str = path.to_string_lossy().to_string();
    app_config::add_editor_scan_path(&path_str)?;
    Ok(path_str)
}

#[command]
pub fn remove_editor_scan_path(path: String) -> Result<(), String> {
    app_config::remove_editor_scan_path(&path)
}

// ---------------------------------------------------------------------------
// 自动更新
// ---------------------------------------------------------------------------

#[command]
pub async fn check_update() -> Result<Option<updater::UpdateInfo>, String> {
    let version = env!("CARGO_PKG_VERSION");
    updater::check_for_update(version).await
}

#[command]
pub async fn download_update(app: AppHandle, download_url: String, file_name: String) -> Result<(), String> {
    updater::download_and_install(app, &download_url, &file_name).await
}

#[command]
pub fn cancel_update_download() {
    updater::cancel_download();
}
