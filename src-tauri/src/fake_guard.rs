//! 假 licensing client 守护 —— Unity Hub / 编辑器的统一免许可方案（当前仅 Windows）。
//!
//! Unity 的 `Unity.Licensing.Client.exe` 只通过命名管道 `Unity-LicenseClient-<user>` 提供许可，
//! 协议是明文 JSON（`0x0C` 分帧，见 `tools/hub4/README.md`）。所以不需要修改任何 Unity 二进制：
//! 直接用一个 Node 进程占用同名管道，自己回答 Handshake / Entitlement 查询即可。
//!
//! 一套实现覆盖：
//! - Hub 4.0.x（协议 1.19）
//! - Hub 3.22.x（协议 1.18.3，多一个 `EntitlementsRequest`）
//! - 编辑器 2020.3 / 2021.3 / 2022.3 / 6000.x（协议 1.12 ~ 1.19）
//!
//! 平台：Windows 已完整实现（看门狗走 PowerShell + 启动文件夹）。
//! macOS 的 Unity licensing client 走的是另一套 IPC 通道，尚未验证，这里统一返回
//! `unsupported`，调用方据此隐藏入口，避免给出一个装不上的按钮。
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread::sleep;
use std::time::Duration;

#[cfg(target_os = "windows")]
use std::os::windows::process::CommandExt;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// 本平台是否支持假 client 方案
pub fn supported() -> bool {
    cfg!(target_os = "windows")
}

const FAKE_CLIENT_MJS: &str = include_str!("../../tools/hub4/fake-client.mjs");
const FAKE_GUARD_PS1: &str = include_str!("../../tools/hub4/fake-guard.ps1");
const LAUNCH_VBS: &str = include_str!("../../tools/hub4/launch-fake.vbs");

const LEGACY_STARTUP_VBS: &str = "UnityHub4-Guard.vbs";
const NEW_STARTUP_VBS: &str = "UnityHub4-FakeClient.vbs";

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

/// `unsupported` | `not_installed` | `stopped` | `running`
pub fn status() -> String {
    if !supported() {
        return "unsupported".into();
    }
    let dir = guard_dir();
    let startup_ok = startup_vbs(NEW_STARTUP_VBS).map(|p| p.exists()).unwrap_or(false);
    if !dir.exists() && !startup_ok {
        return "not_installed".into();
    }
    if guard_running() {
        "running".into()
    } else {
        "stopped".into()
    }
}

/// 看门狗用 fake-guard.lock 独占打开表示存活
fn guard_running() -> bool {
    let lock = hub_state_dir().join("fake-guard.lock");
    if !lock.exists() {
        return false;
    }
    match fs::OpenOptions::new().write(true).open(&lock) {
        Ok(_) => false,
        Err(_) => true,
    }
}

fn hidden_cmd(program: &str) -> Command {
    let mut cmd = Command::new(program);
    #[cfg(target_os = "windows")]
    cmd.creation_flags(CREATE_NO_WINDOW);
    cmd
}

fn with_bom(text: &str) -> Vec<u8> {
    let bytes = text.as_bytes();
    // include_str! 会把源文件自身的 BOM 保留成 U+FEFF，所以这里必须先检查，
    // 否则会写出双 BOM（EF BB BF EF BB BF），PowerShell 会把第二个 BOM 当成
    // U+FEFF 字符塞进注释行开头，报 "?# ... CommandNotFoundException" 并让整段脚本失效。
    if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
        return bytes.to_vec();
    }
    let mut v = Vec::with_capacity(bytes.len() + 3);
    v.extend_from_slice(&[0xEF, 0xBB, 0xBF]);
    v.extend_from_slice(bytes);
    v
}

fn write_guard_files() -> Result<(), String> {
    let dir = guard_dir();
    fs::create_dir_all(&dir).map_err(|e| format!("创建 {} 失败: {e}", dir.display()))?;

    fs::write(dir.join("fake-client.mjs"), FAKE_CLIENT_MJS)
        .map_err(|e| format!("写入 fake-client.mjs 失败: {e}"))?;
    // PowerShell 5.1 按 ANSI 解析无 BOM 的 UTF-8，中文注释会破坏语法
    fs::write(dir.join("fake-guard.ps1"), with_bom(FAKE_GUARD_PS1))
        .map_err(|e| format!("写入 fake-guard.ps1 失败: {e}"))?;
    // vbs 必须纯 ASCII
    fs::write(dir.join("launch-fake.vbs"), LAUNCH_VBS)
        .map_err(|e| format!("写入 launch-fake.vbs 失败: {e}"))?;
    Ok(())
}

fn write_startup_entry() -> Result<(), String> {
    let path = startup_vbs(NEW_STARTUP_VBS).ok_or("找不到启动文件夹")?;
    let ps1 = guard_dir().join("fake-guard.ps1");
    let body = format!(
        "Option Explicit\r\n' UniFree - Unity fake licensing client guard (hidden, no console)\r\nDim sh\r\nSet sh = CreateObject(\"WScript.Shell\")\r\nsh.Run \"powershell.exe -NoProfile -ExecutionPolicy Bypass -File \"\"{}\"\"\", 0, False\r\n",
        ps1.display()
    );
    fs::write(&path, body).map_err(|e| format!("写启动项失败: {e}"))?;
    Ok(())
}

fn remove_legacy_startup() {
    if let Some(p) = startup_vbs(LEGACY_STARTUP_VBS) {
        let _ = fs::remove_file(p);
    }
}

fn stop_legacy_guard() {
    let _ = hidden_cmd("powershell")
        .args([
            "-NoProfile",
            "-Command",
            "Get-CimInstance Win32_Process -Filter \"Name='powershell.exe'\" | Where-Object { $_.CommandLine -match 'hub4-guard\\.ps1' } | ForEach-Object { Stop-Process -Id $_.ProcessId -Force -ErrorAction SilentlyContinue }",
        ])
        .output();
}

pub fn stop_hub() {
    let _ = hidden_cmd("powershell")
        .args([
            "-NoProfile",
            "-Command",
            "Get-Process -Name 'Unity Hub' -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue",
        ])
        .output();
}

fn stop_fake_guard() {
    let stop = hub_state_dir().join("fake-guard.stop");
    let _ = fs::write(&stop, "1");
    sleep(Duration::from_millis(2500));
}

fn kill_fake_processes() {
    let _ = hidden_cmd("powershell")
        .args([
            "-NoProfile",
            "-Command",
            "Get-CimInstance Win32_Process -Filter \"Name='node.exe'\" | Where-Object { $_.CommandLine -match 'fake-client\\.mjs' } | ForEach-Object { Stop-Process -Id $_.ProcessId -Force -ErrorAction SilentlyContinue }; Get-CimInstance Win32_Process -Filter \"Name='powershell.exe'\" | Where-Object { $_.CommandLine -match 'fake-guard\\.ps1' } | ForEach-Object { Stop-Process -Id $_.ProcessId -Force -ErrorAction SilentlyContinue }",
        ])
        .output();
}

fn start_guard() {
    // 必须清掉停止信号：install() 前面调过 stop_fake_guard() 写了这个文件，
    // 不清的话新拉起的看门狗一进循环就看到它，立刻退出（日志里表现为
    // "started" 紧跟 "收到停止信号，退出"）。
    let _ = fs::remove_file(hub_state_dir().join("fake-guard.stop"));

    let vbs = guard_dir().join("launch-fake.vbs");
    let _ = hidden_cmd("wscript").arg("//nologo").arg(&vbs).spawn();
    sleep(Duration::from_millis(1500));

    let ps1 = guard_dir().join("fake-guard.ps1");
    // 看门狗是常驻死循环进程：必须用 spawn，不能用 output —— 后者会等它退出，
    // 而它永远不会退出，整个 install 就会永久阻塞（UI 卡在"处理中…"）。
    let _ = hidden_cmd("powershell")
        .args([
            "-NoProfile",
            "-ExecutionPolicy",
            "Bypass",
            "-File",
            &ps1.to_string_lossy(),
        ])
        .spawn();
}

/// 安装：部署脚本 + 登录自启 + 启动看门狗，同时清掉老方案残留
pub fn install() -> Result<String, String> {
    if !supported() {
        return Err("当前平台尚未支持：假 licensing client 只在 Windows 上验证过".into());
    }
    stop_legacy_guard();
    remove_legacy_startup();
    stop_hub();
    stop_fake_guard();
    kill_fake_processes();

    write_guard_files()?;
    write_startup_entry()?;
    start_guard();

    sleep(Duration::from_millis(1200));
    Ok(format!(
        "许可服务已启用：看门狗 + 登录自启已就位（{}）",
        guard_dir().display()
    ))
}

pub fn uninstall() -> Result<String, String> {
    if !supported() {
        return Err("当前平台尚未支持".into());
    }
    stop_hub();
    stop_fake_guard();
    kill_fake_processes();

    if let Some(p) = startup_vbs(NEW_STARTUP_VBS) {
        let _ = fs::remove_file(&p);
    }
    for name in ["fake-guard.stop", "fake-guard.pid", "fake-guard.lock"] {
        let _ = fs::remove_file(hub_state_dir().join(name));
    }
    let dir = guard_dir();
    if dir.exists() {
        let _ = fs::remove_dir_all(&dir);
    }
    Ok("许可服务已停用；Hub 会回到自带 client（未授权状态）".into())
}

/// 老版本（改二进制那套）遗留体检，返回 JSON
pub fn legacy_report() -> String {
    let mut flags: Vec<&str> = Vec::new();

    if startup_vbs(LEGACY_STARTUP_VBS).map(|p| p.exists()).unwrap_or(false) {
        flags.push("oldGuardStartup");
    }
    if legacy_guard_dir().exists() {
        flags.push("oldGuardDir");
    }
    if legacy_patched_dir().exists() {
        flags.push("patchedClientCopy");
    }
    if guard_running() {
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
