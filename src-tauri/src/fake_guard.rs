//! 本地许可服务的安装/卸载/状态（Windows + macOS）。
//!
//! 真正的服务实现在 [`crate::fake_service`]：`unifree --service` 常驻，
//! 在 Windows 上占用 `\\.\pipe\Unity-LicenseClient-<user>`，
//! 在 macOS 上占用 `/tmp/Unity-LicenseClient-<user>.sock`，
//! 冒充 Unity 自带 licensing client 并对 Hub / 编辑器的授权查询直接回「已授权」。
//!
//! 本模块只负责：
//! - 写/删登录自启：
//!   - Windows：注册表 `HKCU\...\Run`（`<exe 路径> --service`）
//!   - macOS：LaunchAgent `~/Library/LaunchAgents/com.binaryinject.unifree.license-service.plist`
//! - 拉起 / 停止服务进程
//! - 老方案（改二进制 + PowerShell 看门狗）的体检与清理

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread::sleep;
use std::time::Duration;

#[cfg(target_os = "windows")]
use std::os::windows::process::CommandExt;

#[cfg(target_os = "windows")]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Windows 登录自启的注册表位置与值名
#[cfg(target_os = "windows")]
const RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
#[cfg(target_os = "windows")]
const RUN_VALUE: &str = "UniFreeLicenseService";

#[cfg(target_os = "windows")]
const LEGACY_STARTUP_VBS: &str = "UnityHub4-Guard.vbs";
#[cfg(target_os = "windows")]
const OLD_FAKE_VBS: &str = "UnityHub4-FakeClient.vbs";

/// macOS LaunchAgent 标签与 plist 文件名
#[cfg(target_os = "macos")]
const LAUNCH_AGENT_LABEL: &str = "com.binaryinject.unifree.license-service";
#[cfg(target_os = "macos")]
const LAUNCH_AGENT_PLIST: &str = "com.binaryinject.unifree.license-service.plist";

/// 本平台是否支持该方案
pub fn supported() -> bool {
    cfg!(any(target_os = "windows", target_os = "macos"))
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

#[cfg(target_os = "windows")]
fn startup_dir() -> Option<PathBuf> {
    dirs::config_dir().map(|c| {
        c.join("Microsoft")
            .join("Windows")
            .join("Start Menu")
            .join("Programs")
            .join("Startup")
    })
}

#[cfg(target_os = "windows")]
fn startup_vbs(name: &str) -> Option<PathBuf> {
    startup_dir().map(|d| d.join(name))
}

#[cfg(target_os = "macos")]
fn launch_agent_plist_path() -> Option<PathBuf> {
    dirs::home_dir().map(|h| {
        h.join("Library")
            .join("LaunchAgents")
            .join(LAUNCH_AGENT_PLIST)
    })
}

#[cfg(target_os = "macos")]
fn macos_gui_domain() -> String {
    let uid = unsafe { libc::getuid() };
    format!("gui/{uid}")
}

/// 2.x 在 macOS 上的包外备份路径（与旧版 `patcher::backup_path` 保持一致，纯只读不建目录）
#[cfg(target_os = "macos")]
pub(crate) fn macos_backup_path(path: &Path) -> PathBuf {
    let base = dirs::data_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("UniFree")
        .join("backups");
    let key: String = path
        .to_string_lossy()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    base.join(key)
        .join(path.file_name().unwrap_or_else(|| std::ffi::OsStr::new("backup")))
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

#[cfg(target_os = "windows")]
fn hidden_cmd(program: &str) -> Command {
    let mut cmd = Command::new(program);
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

/// 服务独占持有 `service.lock`；能拿到锁说明它没在跑
fn service_running() -> bool {
    let lock = service_lock_path();
    if !lock.exists() {
        return false;
    }

    #[cfg(target_os = "windows")]
    {
        match fs::OpenOptions::new().write(true).open(&lock) {
            Ok(_) => false,
            Err(_) => true,
        }
    }

    #[cfg(target_os = "macos")]
    {
        use std::os::fd::AsRawFd;
        let Ok(file) = fs::OpenOptions::new().read(true).write(true).open(&lock) else {
            return false;
        };
        let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
        if rc == 0 {
            unsafe {
                libc::flock(file.as_raw_fd(), libc::LOCK_UN);
            }
            false
        } else {
            true
        }
    }

    #[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
    {
        false
    }
}

fn startup_installed() -> bool {
    #[cfg(target_os = "windows")]
    {
        hidden_cmd("reg")
            .args(["query", RUN_KEY, "/v", RUN_VALUE])
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false)
    }

    #[cfg(target_os = "macos")]
    {
        launch_agent_plist_path()
            .map(|p| p.exists())
            .unwrap_or(false)
    }

    #[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
    {
        false
    }
}

#[cfg(target_os = "macos")]
fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

fn write_startup_entry() -> Result<(), String> {
    #[cfg(target_os = "windows")]
    {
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

    #[cfg(target_os = "macos")]
    {
        let exe = exe_path()?;
        let plist_path =
            launch_agent_plist_path().ok_or_else(|| "无法定位 ~/Library/LaunchAgents".to_string())?;
        if let Some(parent) = plist_path.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("创建 LaunchAgents 目录失败: {e}"))?;
        }
        let exe_escaped = xml_escape(&exe.to_string_lossy());
        let content = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key>
    <string>{LAUNCH_AGENT_LABEL}</string>
    <key>ProgramArguments</key>
    <array>
        <string>{exe_escaped}</string>
        <string>--service</string>
    </array>
    <key>RunAtLoad</key>
    <true/>
    <key>KeepAlive</key>
    <dict>
        <key>SuccessfulExit</key>
        <false/>
    </dict>
    <key>ProcessType</key>
    <string>Background</string>
</dict>
</plist>
"#
        );
        fs::write(&plist_path, content)
            .map_err(|e| format!("写入 LaunchAgent 失败 ({}): {e}", plist_path.display()))?;
        Ok(())
    }

    #[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
    {
        Err("当前平台不支持登录自启".into())
    }
}

fn remove_startup_entry() {
    #[cfg(target_os = "windows")]
    {
        let _ = hidden_cmd("reg")
            .args(["delete", RUN_KEY, "/v", RUN_VALUE, "/f"])
            .output();
    }

    #[cfg(target_os = "macos")]
    {
        if let Some(plist_path) = launch_agent_plist_path() {
            let domain = macos_gui_domain();
            let _ = Command::new("/bin/launchctl")
                .args(["bootout", &domain])
                .arg(&plist_path)
                .output();
            let _ = Command::new("/bin/launchctl")
                .args(["unload", "-w"])
                .arg(&plist_path)
                .output();
            let _ = fs::remove_file(&plist_path);
        }
    }
}

fn remove_legacy_startup() {
    #[cfg(target_os = "windows")]
    {
        for name in [LEGACY_STARTUP_VBS, OLD_FAKE_VBS] {
            if let Some(p) = startup_vbs(name) {
                let _ = fs::remove_file(p);
            }
        }
    }
}

/// 关掉 Hub（以及残留的真实 licensing client）
pub fn stop_hub() {
    #[cfg(target_os = "windows")]
    {
        crate::fake_service::kill_processes_by_name("Unity Hub.exe");
        sleep(Duration::from_millis(600));
    }

    #[cfg(target_os = "macos")]
    {
        crate::fake_service::kill_processes_by_name("Unity Hub");
        crate::fake_service::kill_processes_by_name_force("Unity.Licensing.Client");
        crate::fake_service::kill_processes_by_name_force("Unity.Licensing.Client.real");
        sleep(Duration::from_millis(600));
        if crate::fake_service::process_exists_by_name("Unity Hub") {
            crate::fake_service::kill_processes_by_name_force("Unity Hub");
            sleep(Duration::from_millis(300));
        }
    }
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
            if pid != std::process::id() {
                #[cfg(target_os = "windows")]
                {
                    let _ = hidden_cmd("taskkill")
                        .args(["/PID", &pid.to_string(), "/F"])
                        .output();
                }
                #[cfg(target_os = "macos")]
                {
                    unsafe {
                        libc::kill(pid as libc::pid_t, libc::SIGKILL);
                    }
                }
                sleep(Duration::from_millis(500));
            }
        }
    }
    let _ = fs::remove_file(dir.join("fake-guard.stop"));
    !service_running()
}

/// 拉起服务：同一个可执行文件加 `--service`，全程无窗口
fn start_service() -> Result<(), String> {
    let dir = guard_dir();
    fs::create_dir_all(&dir).map_err(|e| format!("创建 {} 失败: {e}", dir.display()))?;
    // 上一次 stop 留下的信号必须清掉，否则新进程一进循环就退出
    let _ = fs::remove_file(dir.join("fake-guard.stop"));

    #[cfg(target_os = "windows")]
    {
        let exe = exe_path()?;
        let mut cmd = Command::new(&exe);
        cmd.arg("--service");
        cmd.creation_flags(CREATE_NO_WINDOW);
        cmd.spawn()
            .map_err(|e| format!("启动许可服务失败: {e}"))?;

        for _ in 0..20 {
            sleep(Duration::from_millis(150));
            if service_running() {
                return Ok(());
            }
        }
        Ok(())
    }

    #[cfg(target_os = "macos")]
    {
        // 优先通过 launchctl bootstrap 启动（与开机自启使用同一条链路）
        if let Some(plist_path) = launch_agent_plist_path() {
            if plist_path.exists() {
                let domain = macos_gui_domain();
                let _ = Command::new("/bin/launchctl")
                    .args(["bootout", &domain])
                    .arg(&plist_path)
                    .output();
                sleep(Duration::from_millis(100));
                let boot = Command::new("/bin/launchctl")
                    .args(["bootstrap", &domain])
                    .arg(&plist_path)
                    .output();
                if boot.map(|o| o.status.success()).unwrap_or(false) {
                    for _ in 0..15 {
                        sleep(Duration::from_millis(150));
                        if service_running() {
                            return Ok(());
                        }
                    }
                }
            }
        }

        // 兜底：若当前会话下 launchctl 不可用，直接拉起独立后台进程
        if !service_running() {
            use std::process::Stdio;
            let exe = exe_path()?;
            Command::new(&exe)
                .arg("--service")
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .map_err(|e| format!("启动许可服务失败: {e}"))?;

            for _ in 0..20 {
                sleep(Duration::from_millis(150));
                if service_running() {
                    return Ok(());
                }
            }
        }
        Ok(())
    }

    #[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
    {
        Err("当前平台尚未支持".into())
    }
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
        return Err("当前平台尚未支持：本地许可服务目前仅支持 Windows 与 macOS".into());
    }
    remove_legacy_startup();
    stop_hub();
    stop_service();
    cleanup_old_scripts();

    write_startup_entry()?;
    start_service()?;

    sleep(Duration::from_millis(600));
    if !service_running() {
        let log_hint = if cfg!(target_os = "macos") {
            "~/Library/Application Support/UnityHub/fake-service.log"
        } else {
            "%APPDATA%\\UnityHub\\fake-service.log"
        };
        return Err(format!("许可服务没能启动，请查看 {log_hint}"));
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

/// 2.x 在所有平台对 Unity Hub 打补丁时涉及的目标文件列表
fn hub_legacy_targets() -> Vec<PathBuf> {
    let lic_dir = crate::scanner::hub_licensing_dir();
    let res_dir = crate::scanner::hub_resources_path();
    let hub_dir = crate::scanner::hub_install_dir();

    #[cfg(target_os = "macos")]
    {
        vec![
            lic_dir.join("Unity.Licensing.EntitlementResolver.dll"),
            lic_dir.join("Unity.Licensing.Client"),
            lic_dir.join("Unity.Licensing.Client.exe"),
            lic_dir.join("System.Security.Cryptography.Xml.dll"),
            res_dir.join("app.asar"),
            hub_dir
                .join("Contents")
                .join("Frameworks")
                .join("Electron Framework.framework")
                .join("Electron Framework"),
        ]
    }

    #[cfg(target_os = "windows")]
    {
        vec![
            lic_dir.join("Unity.Licensing.EntitlementResolver.dll"),
            lic_dir.join("Unity.Licensing.Client.exe"),
            lic_dir.join("Unity.Licensing.Client.dll"),
            lic_dir.join("System.Security.Cryptography.Xml.dll"),
            res_dir.join("app.asar"),
            hub_dir.join("Unity Hub.exe"),
        ]
    }

    #[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
    {
        vec![
            lic_dir.join("Unity.Licensing.EntitlementResolver.dll"),
            lic_dir.join("System.Security.Cryptography.Xml.dll"),
            res_dir.join("app.asar"),
            hub_dir.join("unityhub"),
        ]
    }
}

/// 单个目标文件对应的候选备份路径（macOS 优先包外备份，其次同目录 `.bak`）
fn target_backup_candidates(target: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    #[cfg(target_os = "macos")]
    {
        out.push(macos_backup_path(target));
    }
    if let (Some(dir), Some(name)) = (target.parent(), target.file_name()) {
        let bak = dir.join(format!("{}.bak", name.to_string_lossy()));
        if !out.contains(&bak) {
            out.push(bak);
        }
    }
    out
}

/// 检查 Unity Hub 是否存在 2.x 遗留补丁（Windows / macOS 通用）
fn has_hub_legacy_patch() -> bool {
    let res_dir = crate::scanner::hub_resources_path();
    if res_dir.join("app").exists() {
        return true;
    }
    #[cfg(target_os = "macos")]
    {
        let lic_dir = crate::scanner::hub_licensing_dir();
        if lic_dir.join("Unity.Licensing.Client.real").exists() {
            return true;
        }
    }
    hub_legacy_targets()
        .iter()
        .any(|t| target_backup_candidates(t).iter().any(|b| b.exists()))
}

/// macOS：2.x 补丁曾对 `.app` 做过 ad-hoc 重签，还原原文件后旧 `_CodeSignature` 与还原文件
/// 不再匹配，必须重新做一次 ad-hoc 签名以保证应用签名有效、可正常启动。
#[cfg(target_os = "macos")]
fn resign_app_bundle(app: &Path) -> Result<(), String> {
    if !app.exists() {
        return Ok(());
    }
    let _ = Command::new("/usr/bin/xattr")
        .args(["-dr", "com.apple.quarantine"])
        .arg(app)
        .output();
    let out = Command::new("/usr/bin/codesign")
        .args(["--force", "--deep", "--sign", "-"])
        .arg(app)
        .output()
        .map_err(|e| format!("执行 codesign 失败: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "codesign 重签 {} 失败: {}",
            app.display(),
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(())
}

/// 从候选备份还原单个目标文件（非 macOS）
#[cfg(not(target_os = "macos"))]
fn restore_target_from_backup(target: &Path) -> Result<bool, String> {
    let Some(parent) = target.parent() else {
        return Ok(false);
    };
    if !parent.exists() {
        return Ok(false);
    }
    for bak in target_backup_candidates(target) {
        if !bak.exists() {
            continue;
        }
        fs::copy(&bak, target).map_err(|e| format!("还原 {} 失败: {e}", target.display()))?;
        let _ = fs::remove_file(&bak);
        return Ok(true);
    }
    Ok(false)
}

/// macOS：需要提权执行的单步还原操作（仅在直接写 `.app` 遇到 EPERM/EACCES 时收集）
#[cfg(target_os = "macos")]
#[derive(Clone)]
enum MacRestoreOp {
    RemoveDir(PathBuf),
    RestoreShim { real: PathBuf, shim: PathBuf },
    CopyFromBackup { bak: PathBuf, target: PathBuf },
    ResignApp(PathBuf),
}

#[cfg(target_os = "macos")]
fn is_macos_tcc_eperm(err: &std::io::Error) -> bool {
    err.raw_os_error() == Some(1)
}

#[cfg(target_os = "macos")]
fn is_unix_eacces(err: &std::io::Error) -> bool {
    err.raw_os_error() == Some(13)
}

/// 打开 macOS「系统设置 → 隐私与安全性 → App 管理」
#[cfg(target_os = "macos")]
fn open_macos_app_management_settings() {
    let _ = Command::new("/usr/bin/open")
        .arg("x-apple.systempreferences:com.apple.preference.security?Privacy_AppBundles")
        .spawn();
}

#[cfg(target_os = "macos")]
fn shell_single_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

#[cfg(target_os = "macos")]
fn build_macos_restore_script(ops: &[MacRestoreOp]) -> String {
    let mut lines = vec!["set -e".to_string()];
    let mut resigned: Vec<PathBuf> = Vec::new();

    for op in ops {
        match op {
            MacRestoreOp::RemoveDir(dir) => {
                let q = shell_single_quote(&dir.to_string_lossy());
                lines.push(format!("rm -rf {q}"));
            }
            MacRestoreOp::RestoreShim { real, shim } => {
                let qr = shell_single_quote(&real.to_string_lossy());
                let qs = shell_single_quote(&shim.to_string_lossy());
                lines.push(format!("mv -f {qr} {qs}"));
            }
            MacRestoreOp::CopyFromBackup { bak, target } => {
                let qb = shell_single_quote(&bak.to_string_lossy());
                let qt = shell_single_quote(&target.to_string_lossy());
                lines.push(format!("cp -f {qb} {qt}"));
                lines.push(format!("rm -f {qb}"));
                if let Some(parent) = bak.parent() {
                    let qp = shell_single_quote(&parent.to_string_lossy());
                    lines.push(format!("rmdir {qp} 2>/dev/null || true"));
                }
            }
            MacRestoreOp::ResignApp(app) => {
                if !resigned.contains(app) && app.exists() {
                    resigned.push(app.clone());
                }
            }
        }
    }

    for app in resigned {
        let qa = shell_single_quote(&app.to_string_lossy());
        lines.push(format!(
            "/usr/bin/xattr -dr com.apple.quarantine {qa} 2>/dev/null || true"
        ));
        lines.push(format!("/usr/bin/codesign --force --deep --sign - {qa}"));
    }

    lines.join("\n")
}

/// 通过 macOS 系统原生授权弹窗（Touch ID / 管理员密码）一次性完成被 TCC 拦截的 `.app` 还原与重签
#[cfg(target_os = "macos")]
fn run_macos_privileged_restore(ops: &[MacRestoreOp]) -> Result<(), String> {
    let script = build_macos_restore_script(ops);
    let out = Command::new("/usr/bin/osascript")
        .args([
            "-e",
            "on run argv",
            "-e",
            "do shell script (item 1 of argv) with prompt \"UniFree 需要管理员权限还原 Unity 旧版补丁并重新签名\" with administrator privileges",
            "-e",
            "end run",
            "--",
            &script,
        ])
        .output()
        .map_err(|e| format!("拉起系统授权弹窗失败: {e}"))?;

    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(format!(
            "系统授权还原失败（可在「系统设置 → 隐私与安全性 → App 管理」授权 UniFree 后重试）：{stderr}"
        ));
    }
    Ok(())
}

/// 还原 Unity Hub 的所有 2.x 遗留补丁（macOS）
#[cfg(target_os = "macos")]
fn restore_hub_legacy(
    privileged_ops: &mut Vec<MacRestoreOp>,
    tcc_blocked: &mut bool,
) -> Result<bool, String> {
    let mut restored_any = false;
    let mut needs_privileged = false;
    let mut errors: Vec<String> = Vec::new();

    // 1. 删除旧式解包目录 resources/app
    let app_dir = crate::scanner::hub_resources_path().join("app");
    if app_dir.exists() {
        match fs::remove_dir_all(&app_dir) {
            Ok(()) => restored_any = true,
            Err(e) if is_macos_tcc_eperm(&e) => *tcc_blocked = true,
            Err(e) if is_unix_eacces(&e) => {
                privileged_ops.push(MacRestoreOp::RemoveDir(app_dir));
                needs_privileged = true;
            }
            Err(e) => errors.push(format!("删除 {} 失败: {e}", app_dir.display())),
        }
    }

    // 2. macOS：还原 Unity.Licensing.Client.real 包装脚本
    let lic_dir = crate::scanner::hub_licensing_dir();
    let real = lic_dir.join("Unity.Licensing.Client.real");
    let shim = lic_dir.join("Unity.Licensing.Client");
    if real.exists() {
        match fs::rename(&real, &shim) {
            Ok(()) => restored_any = true,
            Err(e) if is_macos_tcc_eperm(&e) => *tcc_blocked = true,
            Err(e) if is_unix_eacces(&e) => {
                privileged_ops.push(MacRestoreOp::RestoreShim { real, shim });
                needs_privileged = true;
            }
            Err(rename_err) => match fs::copy(&real, &shim) {
                Ok(_) => {
                    let _ = fs::remove_file(&real);
                    restored_any = true;
                }
                Err(copy_err) if is_macos_tcc_eperm(&copy_err) => *tcc_blocked = true,
                Err(copy_err) if is_unix_eacces(&copy_err) => {
                    privileged_ops.push(MacRestoreOp::RestoreShim { real, shim });
                    needs_privileged = true;
                }
                Err(copy_err) => errors.push(format!(
                    "还原 {} 失败 (rename: {rename_err}; copy: {copy_err})",
                    real.display()
                )),
            },
        }
    }

    // 3. 逐个还原 app.asar、Electron Framework、licensing client 备份
    for target in hub_legacy_targets() {
        let Some(parent) = target.parent() else {
            continue;
        };
        if !parent.exists() {
            continue;
        }
        for bak in target_backup_candidates(&target) {
            if !bak.exists() {
                continue;
            }
            match fs::copy(&bak, &target) {
                Ok(_) => {
                    let _ = fs::remove_file(&bak);
                    if let Some(bak_parent) = bak.parent() {
                        let _ = fs::remove_dir(bak_parent);
                    }
                    restored_any = true;
                }
                Err(e) if is_macos_tcc_eperm(&e) => *tcc_blocked = true,
                Err(e) if is_unix_eacces(&e) => {
                    privileged_ops.push(MacRestoreOp::CopyFromBackup {
                        bak,
                        target: target.clone(),
                    });
                    needs_privileged = true;
                }
                Err(e) => errors.push(format!("还原 {} 失败: {e}", target.display())),
            }
            break;
        }
    }

    // 4. 还原后对 Unity Hub.app 重新做 ad-hoc 签名
    let hub_app = crate::scanner::hub_install_dir();
    if needs_privileged {
        privileged_ops.push(MacRestoreOp::ResignApp(hub_app));
    } else if restored_any {
        if let Err(e) = resign_app_bundle(&hub_app) {
            if e.contains("Operation not permitted") {
                *tcc_blocked = true;
            } else if e.contains("Permission denied") {
                privileged_ops.push(MacRestoreOp::ResignApp(hub_app));
            } else {
                errors.push(e);
            }
        }
    }

    if !errors.is_empty() {
        return Err(errors.join("；"));
    }
    Ok(restored_any)
}

/// 还原 Unity Hub 的所有 2.x 遗留补丁（非 macOS）
#[cfg(not(target_os = "macos"))]
fn restore_hub_legacy() -> Result<bool, String> {
    let mut restored_any = false;
    let mut errors: Vec<String> = Vec::new();

    // 1. 删除旧式解包目录 resources/app
    let app_dir = crate::scanner::hub_resources_path().join("app");
    if app_dir.exists() {
        match fs::remove_dir_all(&app_dir) {
            Ok(()) => restored_any = true,
            Err(e) => errors.push(format!("删除 {} 失败: {e}", app_dir.display())),
        }
    }

    // 2. 逐个还原 app.asar、Hub exe、licensing client 备份
    for target in hub_legacy_targets() {
        match restore_target_from_backup(&target) {
            Ok(true) => restored_any = true,
            Ok(false) => {}
            Err(e) => errors.push(e),
        }
    }

    if !errors.is_empty() {
        return Err(errors.join("；"));
    }
    Ok(restored_any)
}

#[cfg(target_os = "macos")]
fn macos_editor_exe_from_app(app_path: &str) -> PathBuf {
    PathBuf::from(app_path)
        .join("Contents")
        .join("MacOS")
        .join("Unity")
}

/// 老版本（改二进制那套）遗留体检，返回 JSON
pub fn legacy_report() -> String {
    let mut flags: Vec<&str> = Vec::new();

    #[cfg(target_os = "windows")]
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
    if has_hub_legacy_patch() {
        patched_editors.push("Unity Hub".to_string());
    }
    for editor in crate::scanner::scan_installed_editors() {
        let client = PathBuf::from(&editor.dll_path);
        let mut is_patched = client_backups(&client).iter().any(|p| p.exists());
        #[cfg(target_os = "macos")]
        {
            if client
                .parent()
                .map(|d| d.join("Unity.Licensing.Client.real").exists())
                .unwrap_or(false)
            {
                is_patched = true;
            }
            let editor_exe = macos_editor_exe_from_app(&editor.path);
            if macos_backup_path(&editor_exe).exists() {
                is_patched = true;
            }
        }
        if is_patched {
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
/// - 6000.0 ~ 6000.6     → `Unity.Licensing.EntitlementResolver.dll`
/// - >= 6000.7           → `Unity.Licensing.Client(.exe)`
///
/// 所以优先按传入文件名的实际名字找备份，再兜底几个历史写法。
fn client_backups(license_client_path: &Path) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    let Some(dir) = license_client_path.parent() else {
        return out;
    };

    #[cfg(target_os = "macos")]
    {
        let mut candidates = vec![license_client_path.to_path_buf()];
        for name in [
            "Unity.Licensing.Client",
            "Unity.Licensing.EntitlementResolver.dll",
            "System.Security.Cryptography.Xml.dll",
        ] {
            let p = dir.join(name);
            if !candidates.contains(&p) {
                candidates.push(p);
            }
        }
        for target in candidates {
            let bak = macos_backup_path(&target);
            if !out.contains(&bak) {
                out.push(bak);
            }
        }
    }

    if let Some(name) = license_client_path.file_name() {
        let p = dir.join(format!("{}.bak", name.to_string_lossy()));
        if !out.contains(&p) {
            out.push(p);
        }
    }
    for name in [
        "Unity.Licensing.Client.exe.bak",
        "Unity.Licensing.Client.dll.bak",
        "Unity.Licensing.Client.bak",
        "Unity.Licensing.EntitlementResolver.dll.bak",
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
#[cfg(target_os = "macos")]
fn restore_one(
    license_client_path: &Path,
    editor_app_path: &str,
    privileged_ops: &mut Vec<MacRestoreOp>,
    tcc_blocked: &mut bool,
) -> Result<bool, String> {
    let mut restored_any = false;
    let mut needs_privileged = false;
    let mut errors: Vec<String> = Vec::new();

    if let Some(dir) = license_client_path.parent() {
        // 1. 还原 DOTNET_ReadyToRun=0 包装脚本
        let real = dir.join("Unity.Licensing.Client.real");
        let shim = dir.join("Unity.Licensing.Client");
        if real.exists() {
            match fs::rename(&real, &shim) {
                Ok(()) => restored_any = true,
                Err(e) if is_macos_tcc_eperm(&e) => *tcc_blocked = true,
                Err(e) if is_unix_eacces(&e) => {
                    privileged_ops.push(MacRestoreOp::RestoreShim { real, shim });
                    needs_privileged = true;
                }
                Err(rename_err) => match fs::copy(&real, &shim) {
                    Ok(_) => {
                        let _ = fs::remove_file(&real);
                        restored_any = true;
                    }
                    Err(copy_err) if is_macos_tcc_eperm(&copy_err) => *tcc_blocked = true,
                    Err(copy_err) if is_unix_eacces(&copy_err) => {
                        privileged_ops.push(MacRestoreOp::RestoreShim { real, shim });
                        needs_privileged = true;
                    }
                    Err(copy_err) => errors.push(format!(
                        "还原 {} 失败 (rename: {rename_err}; copy: {copy_err})",
                        real.display()
                    )),
                },
            }
        }

        // 2. 还原包外备份的 client 目标文件
        let mut targets = vec![license_client_path.to_path_buf()];
        for name in [
            "Unity.Licensing.Client",
            "Unity.Licensing.EntitlementResolver.dll",
            "System.Security.Cryptography.Xml.dll",
        ] {
            let p = dir.join(name);
            if !targets.contains(&p) {
                targets.push(p);
            }
        }
        for target in targets {
            let bak = macos_backup_path(&target);
            if !bak.exists() {
                continue;
            }
            match fs::copy(&bak, &target) {
                Ok(_) => {
                    let _ = fs::remove_file(&bak);
                    if let Some(parent) = bak.parent() {
                        let _ = fs::remove_dir(parent);
                    }
                    restored_any = true;
                }
                Err(e) if is_macos_tcc_eperm(&e) => *tcc_blocked = true,
                Err(e) if is_unix_eacces(&e) => {
                    privileged_ops.push(MacRestoreOp::CopyFromBackup { bak, target });
                    needs_privileged = true;
                }
                Err(e) => errors.push(format!("还原 {} 失败: {e}", target.display())),
            }
        }
    }

    // 3. 还原 2.9.x 补丁过的编辑器主程序 Unity.app/Contents/MacOS/Unity
    let editor_exe = macos_editor_exe_from_app(editor_app_path);
    let exe_bak = macos_backup_path(&editor_exe);
    if exe_bak.exists() {
        match fs::copy(&exe_bak, &editor_exe) {
            Ok(_) => {
                let _ = fs::remove_file(&exe_bak);
                if let Some(parent) = exe_bak.parent() {
                    let _ = fs::remove_dir(parent);
                }
                restored_any = true;
            }
            Err(e) if is_macos_tcc_eperm(&e) => *tcc_blocked = true,
            Err(e) if is_unix_eacces(&e) => {
                privileged_ops.push(MacRestoreOp::CopyFromBackup {
                    bak: exe_bak,
                    target: editor_exe,
                });
                needs_privileged = true;
            }
            Err(e) => errors.push(format!("还原 {} 失败: {e}", editor_exe.display())),
        }
    }

    // 4. 还原同目录下的 .bak 备份（兜底）
    for bak in client_backups(license_client_path) {
        if !bak.exists() || bak.extension().and_then(|e| e.to_str()) != Some("bak") {
            continue;
        }
        let mut target = bak.clone();
        target.set_extension("");
        match fs::copy(&bak, &target) {
            Ok(_) => {
                let _ = fs::remove_file(&bak);
                restored_any = true;
            }
            Err(e) if is_macos_tcc_eperm(&e) => *tcc_blocked = true,
            Err(e) if is_unix_eacces(&e) => {
                privileged_ops.push(MacRestoreOp::CopyFromBackup { bak, target });
                needs_privileged = true;
            }
            Err(e) => errors.push(format!("还原 {} 失败: {e}", target.display())),
        }
    }

    // 5. 还原原文件后重新 ad-hoc 签名整个 Unity.app
    let app = PathBuf::from(editor_app_path);
    if needs_privileged {
        privileged_ops.push(MacRestoreOp::ResignApp(app));
    } else if restored_any {
        if let Err(e) = resign_app_bundle(&app) {
            if e.contains("Operation not permitted") {
                *tcc_blocked = true;
            } else if e.contains("Permission denied") {
                privileged_ops.push(MacRestoreOp::ResignApp(app));
            } else {
                errors.push(e);
            }
        }
    }

    if !errors.is_empty() {
        return Err(errors.join("；"));
    }
    Ok(restored_any)
}

/// 把某个编辑器目录下的 client 备份还原回去（非 macOS）
#[cfg(not(target_os = "macos"))]
fn restore_one(license_client_path: &Path, _editor_app_path: &str) -> Result<bool, String> {
    let mut restored_any = false;
    let mut errors: Vec<String> = Vec::new();

    for bak in client_backups(license_client_path) {
        if !bak.exists() {
            continue;
        }
        if bak.extension().and_then(|e| e.to_str()) != Some("bak") {
            continue;
        }
        let mut target = bak.clone();
        target.set_extension(""); // 去掉 .bak
        match fs::copy(&bak, &target) {
            Ok(_) => {
                let _ = fs::remove_file(&bak);
                restored_any = true;
            }
            Err(e) => errors.push(format!("还原 {} 失败: {e}", target.display())),
        }
    }

    if !errors.is_empty() {
        return Err(errors.join("；"));
    }
    Ok(restored_any)
}

/// 还原所有被补丁过的 Unity Hub 与 Unity 编辑器（Windows / macOS 通用）
pub fn restore_all_editors() -> Result<String, String> {
    let editors = crate::scanner::scan_installed_editors();

    let mut restored: Vec<String> = Vec::new();
    let mut failed: Vec<String> = Vec::new();
    #[cfg(target_os = "macos")]
    let mut privileged_ops: Vec<MacRestoreOp> = Vec::new();
    #[cfg(target_os = "macos")]
    let mut privileged_labels: Vec<String> = Vec::new();
    #[cfg(target_os = "macos")]
    let mut tcc_labels: Vec<String> = Vec::new();

    if has_hub_legacy_patch() {
        stop_hub();
        #[cfg(target_os = "macos")]
        {
            let before = privileged_ops.len();
            let mut blocked = false;
            match restore_hub_legacy(&mut privileged_ops, &mut blocked) {
                Ok(_) if blocked => tcc_labels.push("Unity Hub".to_string()),
                Ok(true) if privileged_ops.len() == before => restored.push("Unity Hub".to_string()),
                Ok(_) if privileged_ops.len() > before => privileged_labels.push("Unity Hub".to_string()),
                Ok(_) => {}
                Err(e) => failed.push(format!("Unity Hub（{e}）")),
            }
        }
        #[cfg(not(target_os = "macos"))]
        match restore_hub_legacy() {
            Ok(true) => restored.push("Unity Hub".to_string()),
            Ok(false) => {}
            Err(e) => failed.push(format!("Unity Hub（{e}）")),
        }
    }

    for editor in &editors {
        let client = PathBuf::from(&editor.dll_path);
        let mut has_backup = client_backups(&client).iter().any(|p| p.exists());
        #[cfg(target_os = "macos")]
        {
            if client
                .parent()
                .map(|d| d.join("Unity.Licensing.Client.real").exists())
                .unwrap_or(false)
            {
                has_backup = true;
            }
            if macos_backup_path(&macos_editor_exe_from_app(&editor.path)).exists() {
                has_backup = true;
            }
        }
        if !has_backup {
            continue;
        }
        #[cfg(target_os = "macos")]
        {
            let before = privileged_ops.len();
            let mut blocked = false;
            match restore_one(&client, &editor.path, &mut privileged_ops, &mut blocked) {
                Ok(_) if blocked => tcc_labels.push(editor.version.clone()),
                Ok(true) if privileged_ops.len() == before => restored.push(editor.version.clone()),
                Ok(_) if privileged_ops.len() > before => privileged_labels.push(editor.version.clone()),
                Ok(_) => {}
                Err(e) => failed.push(format!("{}（{e}）", editor.version)),
            }
        }
        #[cfg(not(target_os = "macos"))]
        match restore_one(&client, &editor.path) {
            Ok(true) => restored.push(editor.version.clone()),
            Ok(false) => {}
            Err(e) => failed.push(format!("{}（{e}）", editor.version)),
        }
    }

    // macOS：遇到 EACCES（文件属主权限不足）时弹一次管理员授权框
    #[cfg(target_os = "macos")]
    if !privileged_ops.is_empty() {
        match run_macos_privileged_restore(&privileged_ops) {
            Ok(()) => {
                for label in privileged_labels {
                    if !restored.contains(&label) {
                        restored.push(label);
                    }
                }
            }
            Err(e) => {
                let target_desc = if privileged_labels.is_empty() {
                    "Unity".to_string()
                } else {
                    privileged_labels.join(", ")
                };
                failed.push(format!("{target_desc}（{e}）"));
            }
        }
    }

    // macOS：遇到 EPERM（os error 1，App 管理 TCC 拦截）时直接打开系统设置对应页面
    #[cfg(target_os = "macos")]
    if !tcc_labels.is_empty() {
        open_macos_app_management_settings();
        failed.push(format!(
            "{}（被 macOS「App 管理」权限拦截：已打开「系统设置 → 隐私与安全性 → App 管理」，请开启 UniFree 开关后重试；若列表未出现，点左下角 + 添加 /Applications/UniFree.app）",
            tcc_labels.join(", ")
        ));
    }

    if editors.is_empty() && restored.is_empty() && failed.is_empty() {
        return Ok("没有扫描到需要还原的 Hub 或 Unity 编辑器补丁".into());
    }

    let mut msg = String::new();
    if restored.is_empty() && failed.is_empty() {
        msg.push_str("没有发现需要还原的旧版补丁");
    }
    if !restored.is_empty() {
        msg.push_str(&format!(
            "已还原 {} 项：{}",
            restored.len(),
            restored.join(", ")
        ));
    }
    if !failed.is_empty() {
        if !msg.is_empty() {
            msg.push('；');
        }
        msg.push_str(&format!(
            "{} 项还原失败：{}",
            failed.len(),
            failed.join("；")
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn supported_on_windows_and_macos() {
        #[cfg(any(target_os = "windows", target_os = "macos"))]
        assert!(supported());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_xml_escape_and_backup_path() {
        assert_eq!(
            xml_escape("/Applications/UniFree & <Test>.app/unifree"),
            "/Applications/UniFree &amp; &lt;Test&gt;.app/unifree"
        );
        let p = Path::new("/Applications/Unity/Hub/Editor/6000.3.28f1/Unity.app/Contents/MacOS/Unity");
        let bak = macos_backup_path(p);
        assert!(bak
            .to_string_lossy()
            .ends_with("_Applications_Unity_Hub_Editor_6000_3_28f1_Unity_app_Contents_MacOS_Unity/Unity"));
        assert_eq!(
            shell_single_quote("/Applications/Unity Hub.app/it's/app.asar"),
            "'/Applications/Unity Hub.app/it'\\''s/app.asar'"
        );
    }
}
