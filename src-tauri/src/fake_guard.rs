//! 本地许可服务的安装 / 卸载 / 状态 / 开机自启（Windows + macOS）。
//!
//! 真正的服务实现在 [`crate::fake_service`]：`unifree --service` 常驻，
//! 在 Windows 上占用 `\\.\pipe\Unity-LicenseClient-<user>`，
//! 在 macOS 上占用 `/tmp/Unity-LicenseClient-<user>.sock`。
//!
//! 2.x 旧版补丁的检测与还原拆在 [`crate::legacy_restore`]，这里做重导出保持接口兼容。

use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::thread::sleep;
use std::time::Duration;

#[cfg(target_os = "windows")]
use std::os::windows::process::CommandExt;

pub use crate::legacy_restore::{cleanup_legacy_files, legacy_report, restore_all_editors};

#[cfg(target_os = "windows")]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Windows 登录自启注册表项
#[cfg(target_os = "windows")]
const RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
#[cfg(target_os = "windows")]
const RUN_VALUE: &str = "UniFreeLicenseService";

#[cfg(target_os = "windows")]
pub(crate) const LEGACY_STARTUP_VBS: &str = "UnityHub4-Guard.vbs";
#[cfg(target_os = "windows")]
const OLD_FAKE_VBS: &str = "UnityHub4-FakeClient.vbs";

/// macOS LaunchAgent 标签与 plist 文件名
#[cfg(target_os = "macos")]
const LAUNCH_AGENT_LABEL: &str = "com.binaryinject.unifree.license-service";
#[cfg(target_os = "macos")]
const LAUNCH_AGENT_PLIST: &str = "com.binaryinject.unifree.license-service.plist";

/// 本平台是否支持本地许可服务
pub fn supported() -> bool {
    cfg!(any(target_os = "windows", target_os = "macos"))
}

pub(crate) fn hub_state_dir() -> PathBuf {
    crate::scanner::hub_app_data()
}

fn guard_dir() -> PathBuf {
    hub_state_dir().join("fake-guard")
}

#[cfg(target_os = "windows")]
pub(crate) fn startup_vbs(name: &str) -> Option<PathBuf> {
    dirs::config_dir().map(|c| {
        c.join("Microsoft")
            .join("Windows")
            .join("Start Menu")
            .join("Programs")
            .join("Startup")
            .join(name)
    })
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

/// 运行中的服务是否处于高于桌面 Shell 的提权状态（仅 Windows 有效；
/// 当桌面 Shell 为普通权限而服务提权时，普通权限 Unity Hub 连接命名管道会被拒）
pub fn service_elevated() -> bool {
    #[cfg(target_os = "windows")]
    {
        if !service_running() {
            return false;
        }
        // 桌面 Shell 自身已提权（如内置 Administrator 或关闭 UAC）时，
        // Unity Hub 与服务同级运行，不存在权限不匹配。
        if crate::fake_service::is_shell_elevated() {
            return false;
        }
        let Ok(text) = fs::read_to_string(guard_dir().join("service.pid")) else {
            return false;
        };
        let Ok(pid) = text.trim().parse::<u32>() else {
            return false;
        };
        match crate::fake_service::is_pid_elevated(pid) {
            Some(elevated) => elevated,
            // 无法查询令牌（通常说明目标进程完整性级别高于当前普通进程）
            None => !crate::fake_service::is_current_process_elevated(),
        }
    }

    #[cfg(not(target_os = "windows"))]
    {
        false
    }
}

fn service_lock_path() -> PathBuf {
    guard_dir().join("service.lock")
}

/// 服务独占持有 `service.lock`；能拿到锁说明它没在跑
pub(crate) fn service_running() -> bool {
    let lock = service_lock_path();
    if !lock.exists() {
        return false;
    }

    #[cfg(target_os = "windows")]
    {
        fs::OpenOptions::new().write(true).open(&lock).is_err()
    }

    #[cfg(target_os = "macos")]
    {
        use std::os::fd::AsRawFd;
        let Ok(file) = fs::OpenOptions::new().read(true).write(true).open(&lock) else {
            return false;
        };
        if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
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
                "add", RUN_KEY, "/v", RUN_VALUE, "/t", "REG_SZ", "/d", &cmdline, "/f",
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
        let plist_path = launch_agent_plist_path()
            .ok_or_else(|| "无法定位 ~/Library/LaunchAgents".to_string())?;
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
    for _ in 0..30 {
        sleep(Duration::from_millis(200));
        if !service_running() {
            let _ = fs::remove_file(dir.join("fake-guard.stop"));
            return true;
        }
    }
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
                unsafe {
                    libc::kill(pid as libc::pid_t, libc::SIGKILL);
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
    let _ = fs::remove_file(dir.join("fake-guard.stop"));

    #[cfg(target_os = "windows")]
    {
        let exe = exe_path()?;
        let need_de_elevate = crate::fake_service::is_current_process_elevated()
            && !crate::fake_service::is_shell_elevated();
        if need_de_elevate {
            crate::fake_service::spawn_de_elevated(&exe, "--service")?;
        } else {
            let mut cmd = Command::new(&exe);
            cmd.arg("--service");
            cmd.creation_flags(CREATE_NO_WINDOW);
            cmd.spawn()
                .map_err(|e| format!("启动许可服务失败: {e}"))?;
        }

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
    if service_elevated() {
        return Err("许可服务以管理员权限运行，普通权限的 Unity Hub 将无法连接，请以普通权限重启 UniFree 后再启用服务".into());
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
    fn xml_escape_escapes_special_chars() {
        assert_eq!(
            xml_escape("/Applications/UniFree & <Test>.app/unifree"),
            "/Applications/UniFree &amp; &lt;Test&gt;.app/unifree"
        );
    }
}
