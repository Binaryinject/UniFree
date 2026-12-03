//! 2.x 旧版二进制补丁的体检、还原与残留清理（Windows + macOS 通用）。
//!
//! 3.0.0 改为纯本地许可服务后，用户升级上来时需要：
//! 1. 检测旧版补丁（Unity Hub、Unity 编辑器、旧看门狗脚本/目录）；
//! 2. 一键还原所有被修改的文件（macOS 还原后自动 `codesign --force --deep --sign -` 重签，
//!    遇 `EPERM` 引导打开系统设置「App 管理」，遇 `EACCES` 合并为一次管理员授权弹窗）；
//! 3. 清理旧方案残留目录与锁文件。

use std::fs;
use std::path::{Path, PathBuf};

use crate::fake_guard::{hub_state_dir, service_running, stop_hub};

fn legacy_guard_dir() -> PathBuf {
    hub_state_dir().join("unifree-guard")
}

fn legacy_patched_dir() -> PathBuf {
    hub_state_dir().join("patched-client")
}

/// 2.x 在 macOS 上的包外备份路径（与旧版 `patcher::backup_path` 一致，纯只读不建目录）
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

#[cfg(target_os = "macos")]
fn macos_editor_exe_from_app(app_path: &str) -> PathBuf {
    PathBuf::from(app_path)
        .join("Contents")
        .join("MacOS")
        .join("Unity")
}

/// 2.x 对 Unity Hub 打补丁时涉及的目标文件列表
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
    out.push(macos_backup_path(target));
    if let (Some(dir), Some(name)) = (target.parent(), target.file_name()) {
        let bak = dir.join(format!("{}.bak", name.to_string_lossy()));
        if !out.contains(&bak) {
            out.push(bak);
        }
    }
    out
}

/// 编辑器 licensing client 目录下可能被 2.x 补丁过的目标文件列表
fn editor_client_targets(license_client_path: &Path) -> Vec<PathBuf> {
    let Some(dir) = license_client_path.parent() else {
        return Vec::new();
    };
    let mut targets = vec![license_client_path.to_path_buf()];
    for name in [
        "Unity.Licensing.Client.exe",
        "Unity.Licensing.Client.dll",
        "Unity.Licensing.Client",
        "Unity.Licensing.EntitlementResolver.dll",
        "System.Security.Cryptography.Xml.dll",
    ] {
        let p = dir.join(name);
        if !targets.contains(&p) {
            targets.push(p);
        }
    }
    targets
}

fn has_hub_legacy_patch() -> bool {
    if crate::scanner::hub_resources_path().join("app").exists() {
        return true;
    }
    #[cfg(target_os = "macos")]
    if crate::scanner::hub_licensing_dir()
        .join("Unity.Licensing.Client.real")
        .exists()
    {
        return true;
    }
    hub_legacy_targets()
        .iter()
        .any(|t| target_backup_candidates(t).iter().any(|b| b.exists()))
}

fn has_editor_legacy_patch(editor: &crate::scanner::ScannedEditor) -> bool {
    let client = PathBuf::from(&editor.dll_path);
    if editor_client_targets(&client)
        .iter()
        .any(|t| target_backup_candidates(t).iter().any(|b| b.exists()))
    {
        return true;
    }
    #[cfg(target_os = "macos")]
    {
        if client
            .parent()
            .map(|d| d.join("Unity.Licensing.Client.real").exists())
            .unwrap_or(false)
        {
            return true;
        }
        if macos_backup_path(&macos_editor_exe_from_app(&editor.path)).exists() {
            return true;
        }
    }
    false
}

/// 老版本（改二进制那套）遗留体检，返回 JSON `{ flags, patchedEditors }`
pub fn legacy_report() -> String {
    let mut flags: Vec<&str> = Vec::new();

    #[cfg(target_os = "windows")]
    if crate::fake_guard::startup_vbs(crate::fake_guard::LEGACY_STARTUP_VBS)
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
        if has_editor_legacy_patch(&editor) {
            patched_editors.push(editor.version);
        }
    }
    if !patched_editors.is_empty() {
        flags.push("patchedEditors");
    }

    serde_json::json!({
        "flags": flags,
        "patchedEditors": patched_editors,
    })
    .to_string()
}

// ===========================================================================
// macOS 还原执行器：统一封装 shim / 备份复制 / 重签 / TCC EPERM / EACCES 提权
// ===========================================================================

#[cfg(target_os = "macos")]
mod macos_restore {
    use super::*;
    use std::process::Command;

    #[derive(Clone)]
    enum Op {
        RemoveDir(PathBuf),
        RestoreShim { real: PathBuf, shim: PathBuf },
        CopyFromBackup { bak: PathBuf, target: PathBuf },
        ResignApp(PathBuf),
    }

    #[derive(Default)]
    pub(super) struct ItemState {
        restored_any: bool,
        needs_privileged: bool,
        tcc_blocked: bool,
        errors: Vec<String>,
    }

    #[derive(Default)]
    pub(super) struct Batch {
        ops: Vec<Op>,
        privileged_labels: Vec<String>,
        tcc_labels: Vec<String>,
    }

    fn is_tcc_eperm(err: &std::io::Error) -> bool {
        err.raw_os_error() == Some(1)
    }

    fn is_unix_eacces(err: &std::io::Error) -> bool {
        err.raw_os_error() == Some(13)
    }

    pub(super) fn shell_single_quote(s: &str) -> String {
        format!("'{}'", s.replace('\'', "'\\''"))
    }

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

    fn build_script(ops: &[Op]) -> String {
        let mut lines = vec!["set -e".to_string()];
        let mut resigned: Vec<PathBuf> = Vec::new();

        for op in ops {
            match op {
                Op::RemoveDir(dir) => {
                    lines.push(format!("rm -rf {}", shell_single_quote(&dir.to_string_lossy())));
                }
                Op::RestoreShim { real, shim } => {
                    lines.push(format!(
                        "mv -f {} {}",
                        shell_single_quote(&real.to_string_lossy()),
                        shell_single_quote(&shim.to_string_lossy())
                    ));
                }
                Op::CopyFromBackup { bak, target } => {
                    let qb = shell_single_quote(&bak.to_string_lossy());
                    let qt = shell_single_quote(&target.to_string_lossy());
                    lines.push(format!("cp -f {qb} {qt}"));
                    lines.push(format!("rm -f {qb}"));
                    if let Some(parent) = bak.parent() {
                        lines.push(format!(
                            "rmdir {} 2>/dev/null || true",
                            shell_single_quote(&parent.to_string_lossy())
                        ));
                    }
                }
                Op::ResignApp(app) => {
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

    fn run_privileged(ops: &[Op]) -> Result<(), String> {
        let script = build_script(ops);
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

    fn open_app_management_settings() {
        let _ = Command::new("/usr/bin/open")
            .arg("x-apple.systempreferences:com.apple.preference.security?Privacy_AppBundles")
            .spawn();
    }

    impl Batch {
        pub(super) fn remove_dir(&mut self, dir: &Path, state: &mut ItemState) {
            if !dir.exists() {
                return;
            }
            match fs::remove_dir_all(dir) {
                Ok(()) => state.restored_any = true,
                Err(e) if is_tcc_eperm(&e) => state.tcc_blocked = true,
                Err(e) if is_unix_eacces(&e) => {
                    self.ops.push(Op::RemoveDir(dir.to_path_buf()));
                    state.needs_privileged = true;
                }
                Err(e) => state.errors.push(format!("删除 {} 失败: {e}", dir.display())),
            }
        }

        pub(super) fn restore_shim(&mut self, dir: &Path, state: &mut ItemState) {
            let real = dir.join("Unity.Licensing.Client.real");
            if !real.exists() {
                return;
            }
            let shim = dir.join("Unity.Licensing.Client");
            match fs::rename(&real, &shim) {
                Ok(()) => state.restored_any = true,
                Err(e) if is_tcc_eperm(&e) => state.tcc_blocked = true,
                Err(e) if is_unix_eacces(&e) => {
                    self.ops.push(Op::RestoreShim { real, shim });
                    state.needs_privileged = true;
                }
                Err(rename_err) => match fs::copy(&real, &shim) {
                    Ok(_) => {
                        let _ = fs::remove_file(&real);
                        state.restored_any = true;
                    }
                    Err(e) if is_tcc_eperm(&e) => state.tcc_blocked = true,
                    Err(e) if is_unix_eacces(&e) => {
                        self.ops.push(Op::RestoreShim { real, shim });
                        state.needs_privileged = true;
                    }
                    Err(copy_err) => state.errors.push(format!(
                        "还原 {} 失败 (rename: {rename_err}; copy: {copy_err})",
                        real.display()
                    )),
                },
            }
        }

        pub(super) fn restore_target(&mut self, target: &Path, state: &mut ItemState) {
            if !target.parent().map(|p| p.exists()).unwrap_or(false) {
                return;
            }
            for bak in target_backup_candidates(target) {
                if !bak.exists() {
                    continue;
                }
                match fs::copy(&bak, target) {
                    Ok(_) => {
                        let _ = fs::remove_file(&bak);
                        if let Some(parent) = bak.parent() {
                            let _ = fs::remove_dir(parent);
                        }
                        state.restored_any = true;
                    }
                    Err(e) if is_tcc_eperm(&e) => state.tcc_blocked = true,
                    Err(e) if is_unix_eacces(&e) => {
                        self.ops.push(Op::CopyFromBackup {
                            bak,
                            target: target.to_path_buf(),
                        });
                        state.needs_privileged = true;
                    }
                    Err(e) => state
                        .errors
                        .push(format!("还原 {} 失败: {e}", target.display())),
                }
                break;
            }
        }

        pub(super) fn resign_app(&mut self, app: &Path, state: &mut ItemState) {
            if state.needs_privileged {
                self.ops.push(Op::ResignApp(app.to_path_buf()));
            } else if state.restored_any {
                if let Err(e) = resign_app_bundle(app) {
                    if e.contains("Operation not permitted") {
                        state.tcc_blocked = true;
                    } else if e.contains("Permission denied") {
                        self.ops.push(Op::ResignApp(app.to_path_buf()));
                        state.needs_privileged = true;
                    } else {
                        state.errors.push(e);
                    }
                }
            }
        }

        pub(super) fn record(
            &mut self,
            label: String,
            state: ItemState,
            restored: &mut Vec<String>,
            failed: &mut Vec<String>,
        ) {
            if !state.errors.is_empty() {
                failed.push(format!("{label}（{}）", state.errors.join("；")));
            } else if state.tcc_blocked {
                self.tcc_labels.push(label);
            } else if state.needs_privileged {
                self.privileged_labels.push(label);
            } else if state.restored_any {
                restored.push(label);
            }
        }

        pub(super) fn finish(self, restored: &mut Vec<String>, failed: &mut Vec<String>) {
            if !self.ops.is_empty() {
                match run_privileged(&self.ops) {
                    Ok(()) => {
                        for label in self.privileged_labels {
                            if !restored.contains(&label) {
                                restored.push(label);
                            }
                        }
                    }
                    Err(e) => {
                        let desc = if self.privileged_labels.is_empty() {
                            "Unity".to_string()
                        } else {
                            self.privileged_labels.join(", ")
                        };
                        failed.push(format!("{desc}（{e}）"));
                    }
                }
            }
            if !self.tcc_labels.is_empty() {
                open_app_management_settings();
                failed.push(format!(
                    "{}（被 macOS「App 管理」权限拦截：已打开「系统设置 → 隐私与安全性 → App 管理」，请开启 UniFree 开关后重试；若列表未出现，点左下角 + 添加 /Applications/UniFree.app）",
                    self.tcc_labels.join(", ")
                ));
            }
        }
    }
}

#[cfg(not(target_os = "macos"))]
fn restore_target_simple(target: &Path, restored_any: &mut bool, errors: &mut Vec<String>) {
    if !target.parent().map(|p| p.exists()).unwrap_or(false) {
        return;
    }
    for bak in target_backup_candidates(target) {
        if !bak.exists() {
            continue;
        }
        match fs::copy(&bak, target) {
            Ok(_) => {
                let _ = fs::remove_file(&bak);
                *restored_any = true;
            }
            Err(e) => errors.push(format!("还原 {} 失败: {e}", target.display())),
        }
        break;
    }
}

/// 还原所有被补丁过的 Unity Hub 与 Unity 编辑器（Windows / macOS 通用）
pub fn restore_all_editors() -> Result<String, String> {
    let editors = crate::scanner::scan_installed_editors();
    let mut restored: Vec<String> = Vec::new();
    let mut failed: Vec<String> = Vec::new();

    #[cfg(target_os = "macos")]
    {
        let mut batch = macos_restore::Batch::default();

        if has_hub_legacy_patch() {
            stop_hub();
            let mut state = macos_restore::ItemState::default();
            batch.remove_dir(&crate::scanner::hub_resources_path().join("app"), &mut state);
            batch.restore_shim(&crate::scanner::hub_licensing_dir(), &mut state);
            for target in hub_legacy_targets() {
                batch.restore_target(&target, &mut state);
            }
            batch.resign_app(&crate::scanner::hub_install_dir(), &mut state);
            batch.record("Unity Hub".to_string(), state, &mut restored, &mut failed);
        }

        for editor in &editors {
            if !has_editor_legacy_patch(editor) {
                continue;
            }
            let mut state = macos_restore::ItemState::default();
            let client = PathBuf::from(&editor.dll_path);
            if let Some(dir) = client.parent() {
                batch.restore_shim(dir, &mut state);
            }
            for target in editor_client_targets(&client) {
                batch.restore_target(&target, &mut state);
            }
            batch.restore_target(&macos_editor_exe_from_app(&editor.path), &mut state);
            batch.resign_app(Path::new(&editor.path), &mut state);
            batch.record(editor.version.clone(), state, &mut restored, &mut failed);
        }

        batch.finish(&mut restored, &mut failed);
    }

    #[cfg(not(target_os = "macos"))]
    {
        if has_hub_legacy_patch() {
            stop_hub();
            let mut restored_any = false;
            let mut errors = Vec::new();
            let app_dir = crate::scanner::hub_resources_path().join("app");
            if app_dir.exists() {
                match fs::remove_dir_all(&app_dir) {
                    Ok(()) => restored_any = true,
                    Err(e) => errors.push(format!("删除 {} 失败: {e}", app_dir.display())),
                }
            }
            for target in hub_legacy_targets() {
                restore_target_simple(&target, &mut restored_any, &mut errors);
            }
            if !errors.is_empty() {
                failed.push(format!("Unity Hub（{}）", errors.join("；")));
            } else if restored_any {
                restored.push("Unity Hub".to_string());
            }
        }

        for editor in &editors {
            if !has_editor_legacy_patch(editor) {
                continue;
            }
            let mut restored_any = false;
            let mut errors = Vec::new();
            for target in editor_client_targets(Path::new(&editor.dll_path)) {
                restore_target_simple(&target, &mut restored_any, &mut errors);
            }
            if !errors.is_empty() {
                failed.push(format!("{}（{}）", editor.version, errors.join("；")));
            } else if restored_any {
                restored.push(editor.version.clone());
            }
        }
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
        msg.push_str(&format!("{} 项还原失败：{}", failed.len(), failed.join("；")));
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

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_backup_path_and_quoting() {
        let p = Path::new("/Applications/Unity/Hub/Editor/6000.3.28f1/Unity.app/Contents/MacOS/Unity");
        let bak = macos_backup_path(p);
        assert!(bak
            .to_string_lossy()
            .ends_with("_Applications_Unity_Hub_Editor_6000_3_28f1_Unity_app_Contents_MacOS_Unity/Unity"));
        assert_eq!(
            macos_restore::shell_single_quote("/Applications/Unity Hub.app/it's/app.asar"),
            "'/Applications/Unity Hub.app/it'\\''s/app.asar'"
        );
    }

    #[test]
    fn legacy_report_returns_valid_json() {
        let raw = legacy_report();
        let parsed: serde_json::Value = serde_json::from_str(&raw).expect("valid JSON");
        assert!(parsed["flags"].is_array());
        assert!(parsed["patchedEditors"].is_array());
    }
}
