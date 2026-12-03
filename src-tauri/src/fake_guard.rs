//! 本地许可服务的安装/卸载/状态（Windows）。
//!
//! 真正的服务实现在 [`crate::fake_service`]：`unifree.exe --service` 常驻，
//! 占用 `\\.\pipe\Unity-LicenseClient-<user>` 冒充 Unity 自带 licensing client，
//! 并对 Hub / 编辑器的授权查询直接回「已授权」。
//!
//! 本模块只负责：
//! - 写/删登录自启（注册表 `HKCU\...\Run`，值是 `<exe 路径> --service`）
//! - 拉起 / 停止服务进程
//! - 老方案（改二进制 + PowerShell 看门狗）的体检与清理
//!
//! 平台：Windows。macOS 的 licensing client 走另一套 IPC，尚未验证，这里返回
//! `unsupported`，调用方据此隐藏入口。
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;
use std::thread::sleep;

use std::process::Command;

#[cfg(target_os = "windows")]
use std::os::windows::process::CommandExt;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// 登录自启的注册表位置与值名
const RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
const RUN_VALUE: &str = "UniFreeLicenseService";

const LEGACY_STARTUP_VBS: &str = "UnityHub4-Guard.vbs";
const OLD_FAKE_VBS: &str = "UnityHub4-FakeClient.vbs";

/// 本平台是否支持该方案
pub fn supported() -> bool {
    cfg!(target_os = "windows")
}

fn hub_state_dir() -> PathBuf {
    crate::scanner::hub_app_data()
}

fn guard_dir() -> PathBuf {
    hub_state_dir().join("fake-guard")
}

fn legacy_guard_dir() -> PathBuf {
    hub_state_dir().join("unifree-guard")
}

fn legacy_patched_dir() -> PathBuf {
    hub_state_dir().join("patched-client")
}

fn startup_dir() -> Option<PathBuf> {
    dirs::config_dir().map(|c| {
        c.join("Microsoft")
            .join("Windows")
            .join("Start Menu")
            .join("Programs")
            .join("Startup")
    })
}

fn startup_vbs(name: &str) -> Option<PathBuf> {
    startup_dir().map(|d| d.join(name))
}

/// 是否 Hub 4.x（前端据此决定文案）
pub fn is_hub4() -> bool {
    hub_version().map(|v| v.starts_with('4')).unwrap_or(false)
}

fn hub_version() -> Option<String> {
    let text = fs::read_to_string(hub_state_dir().join("hubInfo.json")).ok()?;
    let idx = text.find("\"version\"")?;
    let rest = &text[idx + "\"version\"".len()..];
    let start = rest.find('"')? + 1;
    let end = rest[start..].find('"')? + start;
    Some(rest[start..end].to_string())
}

fn hidden_cmd(program: &str) -> Command {
    let mut cmd = Command::new(program);
    #[cfg(target_os = "windows")]
    cmd.creation_flags(CREATE_NO_WINDOW);
    cmd
}

fn exe_path() -> Result<PathBuf, String> {
    std::env::current_exe().map_err(|e| format!("取当前程序路径失败: {e}"))
}

/// `unsupported` | `not_installed` | `stopped` | `running`
pub fn status() -> String {
    if !supported() {
        return "unsupported".into();
    }
    if !startup_installed() && !service_lock_path().exists() {
        return "not_installed".into();
    }
    if service_running() {
        "running".into()
    } else {
        "stopped".into()
    }
}

fn service_lock_path() -> PathBuf {
    guard_dir().join("service.lock")
}

/// 服务独占持有 `service.lock`；能打开就说明它没在跑
fn service_running() -> bool {
    let lock = service_lock_path();
    if !lock.exists() {
        return false;
    }
    match fs::OpenOptions::new().write(true).open(&lock) {
        Ok(_) => false,
        Err(_) => true,
    }
}

fn startup_installed() -> bool {
    hidden_cmd("reg")
        .args(["query", RUN_KEY, "/v", RUN_VALUE])
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

fn write_startup_entry() -> Result<(), String> {
    let exe = exe_path()?;
    let cmdline = format!("\"{}\" --service", exe.display());
    let out = hidden_cmd("reg")
        .args([
            "add",
            RUN_KEY,
            "/v",
            RUN_VALUE,
            "/t",
            "REG_SZ",
            "/d",
            &cmdline,
            "/f",
        ])
        .output()
        .map_err(|e| format!("写登录自启失败: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "写登录自启失败: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(())
}

fn remove_startup_entry() {
    let _ = hidden_cmd("reg")
        .args(["delete", RUN_KEY, "/v", RUN_VALUE, "/f"])
        .output();
}

fn remove_legacy_startup() {
    for name in [LEGACY_STARTUP_VBS, OLD_FAKE_VBS] {
        if let Some(p) = startup_vbs(name) {
            let _ = fs::remove_file(p);
        }
    }
}

/// 关掉 Hub（它退出时会顺带结束自己拉起的 licensing client）
pub fn stop_hub() {
    crate::fake_service::kill_processes_by_name("Unity Hub.exe");
    sleep(Duration::from_millis(600));
}

/// 写停止信号并等服务退出；退出不了就按 pid 精确杀
fn stop_service() -> bool {
    let dir = guard_dir();
    let _ = fs::create_dir_all(&dir);
    if !service_running() {
        let _ = fs::remove_file(dir.join("fake-guard.stop"));
        return true;
    }
    let _ = fs::write(dir.join("fake-guard.stop"), "1");
    for _ in 0..25 {
        sleep(Duration::from_millis(200));
        if !service_running() {
            let _ = fs::remove_file(dir.join("fake-guard.stop"));
            return true;
        }
    }
    // 兜底：服务 pid
    if let Ok(text) = fs::read_to_string(dir.join("service.pid")) {
        if let Ok(pid) = text.trim().parse::<u32>() {
            let _ = hidden_cmd("taskkill")
                .args(["/PID", &pid.to_string(), "/F"])
                .output();
            sleep(Duration::from_millis(500));
        }
    }
    let _ = fs::remove_file(dir.join("fake-guard.stop"));
    !service_running()
}

/// 拉起服务：同一个 exe 加 `--service`，GUI 子系统所以没有窗口
fn start_service() -> Result<(), String> {
    let dir = guard_dir();
    fs::create_dir_all(&dir).map_err(|e| format!("创建 {} 失败: {e}", dir.display()))?;
    // 上一次 stop 留下的信号必须清掉，否则新进程一进循环就退出
    let _ = fs::remove_file(dir.join("fake-guard.stop"));

    let exe = exe_path()?;
    let mut cmd = Command::new(&exe);
    cmd.arg("--service");
    #[cfg(target_os = "windows")]
    cmd.creation_flags(CREATE_NO_WINDOW);
    cmd.spawn()
        .map_err(|e| format!("启动许可服务失败: {e}"))?;

    // 等管道起来
    for _ in 0..20 {
        sleep(Duration::from_millis(150));
        if service_running() {
            return Ok(());
        }
    }
    Ok(())
}

/// 清掉 2.x/3.0 早期版本的脚本残留（PowerShell 看门狗 + Node 假 client）
fn cleanup_old_scripts() {
    let dir = guard_dir();
    for name in [
        "fake-client.mjs",
        "fake-guard.ps1",
        "launch-fake.vbs",
        "fake-guard.pid",
        "fake-guard.lock",
    ] {
        let p = dir.join(name);
        if p.exists() {
            let _ = fs::remove_file(p);
        }
    }
}

/// 安装：登录自启 + 拉起服务，同时清掉老方案残留
pub fn install() -> Result<String, String> {
    if !supported() {
        return Err("当前平台尚未支持：本地许可服务只在 Windows 上验证过".into());
    }
    remove_legacy_startup();
    stop_hub();
    stop_service();
    cleanup_old_scripts();

    write_startup_entry()?;
    start_service()?;

    sleep(Duration::from_millis(600));
    if !service_running() {
        return Err("许可服务没能启动，请查看 %APPDATA%\\UnityHub\\fake-service.log".into());
    }
    Ok("许可服务已启用：已设置登录自启并启动本地服务".into())
}

pub fn uninstall() -> Result<String, String> {
    if !supported() {
        return Err("当前平台尚未支持".into());
    }
    stop_hub();
    stop_service();
    remove_startup_entry();
    remove_legacy_startup();

    let dir = guard_dir();
    if dir.exists() {
        let _ = fs::remove_dir_all(&dir);
    }
    Ok("许可服务已停用；Hub 会回到自带 client（未授权状态）".into())
}

/// 老版本（改二进制那套）遗留体检，返回 JSON
pub fn legacy_report() -> String {
    let mut flags: Vec<&str> = Vec::new();

    if startup_vbs(LEGACY_STARTUP_VBS)
        .map(|p| p.exists())
        .unwrap_or(false)
    {
        flags.push("oldGuardStartup");
    }
    if legacy_guard_dir().exists() {
        flags.push("oldGuardDir");
    }
    if legacy_patched_dir().exists() {
        flags.push("patchedClientCopy");
    }
    if service_running() {
        flags.push("fakeGuardRunning");
    }

    let mut patched_editors: Vec<String> = Vec::new();
    for editor in crate::scanner::scan_installed_editors() {
        let client = PathBuf::from(&editor.dll_path);
        if client_backups(&client).iter().any(|p| p.exists()) {
            patched_editors.push(editor.version.clone());
        }
    }
    if !patched_editors.is_empty() {
        flags.push("patchedEditors");
    }

    let flags_json = flags
        .iter()
        .map(|f| format!("\"{f}\""))
        .collect::<Vec<_>>()
        .join(",");
    let editors_json = patched_editors
        .iter()
        .map(|v| format!("\"{v}\""))
        .collect::<Vec<_>>()
        .join(",");
    format!("{{\"flags\":[{flags_json}],\"patchedEditors\":[{editors_json}]}}")
}

/// 编辑器 licensing 目标文件旁边的候选备份名
///
/// scanner 会按版本给出正确的补丁目标：
/// - 2020 / 2021 / 2022 → `System.Security.Cryptography.Xml.dll`
/// - 6000.x              → `Unity.Licensing.Client.exe`
///
/// 所以优先按传入文件名的实际名字找 `<name>.bak`，再兜底几个历史写法。
fn client_backups(license_client_path: &Path) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    let Some(dir) = license_client_path.parent() else {
        return out;
    };
    if let Some(name) = license_client_path.file_name() {
        out.push(dir.join(format!("{}.bak", name.to_string_lossy())));
    }
    for name in [
        "Unity.Licensing.Client.exe.bak",
        "Unity.Licensing.Client.dll.bak",
        "System.Security.Cryptography.Xml.dll.bak",
    ] {
        let p = dir.join(name);
        if !out.contains(&p) {
            out.push(p);
        }
    }
    out
}

/// 把某个编辑器目录下的 client 备份还原回去
fn restore_one(license_client_path: &Path) -> Option<String> {
    for bak in client_backups(license_client_path) {
        if !bak.exists() {
            continue;
        }
        let mut target = bak.clone();
        target.set_extension(""); // 去掉 .bak
        if fs::copy(&bak, &target).is_ok() {
            let _ = fs::remove_file(&bak);
            return Some(
                target
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_default(),
            );
        }
    }
    None
}

/// 还原所有被补丁过的编辑器 client
pub fn restore_all_editors() -> Result<String, String> {
    let editors = crate::scanner::scan_installed_editors();
    if editors.is_empty() {
        return Ok("没有扫描到 Unity 编辑器".into());
    }

    let mut restored: Vec<String> = Vec::new();
    let mut failed: Vec<String> = Vec::new();
    let mut pending = 0usize;

    for editor in &editors {
        let client = PathBuf::from(&editor.dll_path);
        let has_backup = client_backups(&client).iter().any(|p| p.exists());
        if !has_backup {
            continue;
        }
        match restore_one(&client) {
            Some(_) => restored.push(editor.version.clone()),
            None => {
                pending += 1;
                failed.push(editor.version.clone());
            }
        }
    }

    let mut msg = String::new();
    if restored.is_empty() && pending == 0 {
        msg.push_str("没有发现需要还原的编辑器补丁");
    }
    if !restored.is_empty() {
        msg.push_str(&format!(
            "已还原 {} 个编辑器：{}",
            restored.len(),
            restored.join(", ")
        ));
    }
    if !failed.is_empty() {
        if !msg.is_empty() {
            msg.push('；');
        }
        msg.push_str(&format!(
            "{} 个还原失败（需要管理员权限）：{}",
            failed.len(),
            failed.join(", ")
        ));
    }
    Ok(msg)
}

/// 清理老方案的目录残留（补丁 client 副本 + 旧守卫脚本 + 旧 lock/pid/log）
pub fn cleanup_legacy_files() -> Vec<String> {
    let mut removed = Vec::new();
    for dir in [legacy_patched_dir(), legacy_guard_dir()] {
        if dir.exists() && fs::remove_dir_all(&dir).is_ok() {
            removed.push(dir.display().to_string());
        }
    }
    for name in [
        "guard.lock",
        "guard.pid",
        "guard.log",
        "guard-state.json",
        "guard.stop",
    ] {
        let p = hub_state_dir().join(name);
        if p.exists() && fs::remove_file(&p).is_ok() {
            removed.push(p.display().to_string());
        }
    }
    removed
}
