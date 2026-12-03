//! Unity Hub 的本地配置项：免登录、禁用自动更新。
//!
//! Unity Hub 的配置优先级为：
//! `defaults → hubSettings → services-config.json → userData/Settings → CLI`。
//! 其中 `hubConfig.json` 只是云端拉取缓存，每次云端刷新都会整份覆盖掉手写字段；
//! 真正会覆盖云端且持久生效的是同目录下的 `Settings`（JSON 文件，无需管理员权限）：
//! - `hubDisableSignInRequired: true` —— 不需要登录也能用（启动路由直接进项目页）
//! - `hubDisableAutoUpdate: true`      —— 禁止自动更新（AutoUpdater 初始化即禁用）
//!
//! 因此本模块将两个开关**同时写入 `Settings` 与 `hubConfig.json`**（兼顾 Hub 3.x 与 4.x），
//! 读取时按 Hub 自身的优先级（`Settings` 优先，缺省回退 `hubConfig.json`）。
use std::fs;
use std::path::{Path, PathBuf};

fn hub_settings_path() -> PathBuf {
    crate::scanner::hub_app_data().join("Settings")
}

fn hub_config_path() -> PathBuf {
    crate::scanner::hub_app_data().join("hubConfig.json")
}

fn read_json_object(path: &Path) -> Option<serde_json::Map<String, serde_json::Value>> {
    let content = fs::read_to_string(path).ok()?;
    let val: serde_json::Value = serde_json::from_str(&content).ok()?;
    val.as_object().cloned()
}

/// `patched`（两项都开）/ `partial` / `original`（两项都关）/ `not_found` / `unknown`
pub fn status() -> String {
    match read_flags() {
        None => {
            if hub_settings_path().exists() || hub_config_path().exists() {
                "unknown".into()
            } else {
                "not_found".into()
            }
        }
        Some((true, true)) => "patched".into(),
        Some((false, false)) => "original".into(),
        Some(_) => "partial".into(),
    }
}

/// 当前两个开关的实际值：
/// - 若 `Settings` 文件已存在（Hub 3.x / 已写过持久层），以 `Settings` 为准，避免
///   `hubConfig.json` 中残留的旧值让 UI 误显示“已启用”；
/// - 否则回退读取 `hubConfig.json`（兼容仅使用 `hubConfig.json` 的 Hub 4.x 环境）。
pub fn read_flags() -> Option<(bool, bool)> {
    let settings_path = hub_settings_path();
    let source = if settings_path.exists() {
        read_json_object(&settings_path)?
    } else {
        read_json_object(&hub_config_path())?
    };

    let signin = source
        .get("hubDisableSignInRequired")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let update = source
        .get("hubDisableAutoUpdate")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    Some((signin, update))
}

fn write_flags_to_file(
    path: &Path,
    disable_signin: bool,
    disable_update: bool,
    create_if_missing: bool,
) -> Result<(), String> {
    if !path.exists() && !create_if_missing {
        return Ok(());
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("创建目录 {} 失败: {e}", parent.display()))?;
    }

    let mut config: serde_json::Value = if path.exists() {
        let content = fs::read_to_string(path)
            .map_err(|e| format!("读取 {} 失败: {e}", path.display()))?;
        if content.trim().is_empty() {
            serde_json::json!({})
        } else {
            serde_json::from_str(&content)
                .map_err(|e| format!("解析 {} 失败: {e}", path.display()))?
        }
    } else {
        serde_json::json!({})
    };

    if !config.is_object() {
        config = serde_json::json!({});
    }
    config["hubDisableSignInRequired"] = serde_json::json!(disable_signin);
    config["hubDisableAutoUpdate"] = serde_json::json!(disable_update);

    let out = serde_json::to_string(&config).map_err(|e| format!("序列化失败: {e}"))?;
    fs::write(path, out).map_err(|e| format!("写入 {} 失败: {e}", path.display()))?;
    Ok(())
}

/// 写入两个开关（双向：false 也会写回，便于取消勾选）
///
/// 同时写入 `Settings`（Hub 3.x/4.x 持久层，不被云端刷新覆盖）和 `hubConfig.json`（若存在）。
pub fn set_flags(disable_signin: bool, disable_update: bool) -> Result<String, String> {
    let settings = hub_settings_path();
    let hub_cfg = hub_config_path();
    let hub_dir = crate::scanner::hub_app_data();
    if !hub_dir.exists() && !settings.exists() && !hub_cfg.exists() {
        return Err(format!("找不到 UnityHub 数据目录：{}", hub_dir.display()));
    }

    write_flags_to_file(&settings, disable_signin, disable_update, true)?;
    write_flags_to_file(&hub_cfg, disable_signin, disable_update, false)?;

    let mut applied = Vec::new();
    if disable_signin {
        applied.push("免登录");
    }
    if disable_update {
        applied.push("禁用自动更新");
    }
    Ok(if applied.is_empty() {
        "已关闭免登录与禁用自动更新（恢复 Hub 默认行为，重启 Hub 生效）".to_string()
    } else {
        format!("已启用：{}（重启 Hub 生效）", applied.join(" + "))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn write_flags_preserves_other_keys_and_toggles_both_ways() {
        let dir = std::env::temp_dir().join(format!("unifree-hub-cfg-{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let path = dir.join("Settings");
        fs::write(&path, r#"{"theme":"dark"}"#).unwrap();

        write_flags_to_file(&path, true, true, true).unwrap();
        let obj = read_json_object(&path).unwrap();
        assert_eq!(obj["theme"], "dark");
        assert_eq!(obj["hubDisableSignInRequired"], true);
        assert_eq!(obj["hubDisableAutoUpdate"], true);

        write_flags_to_file(&path, false, true, true).unwrap();
        let obj = read_json_object(&path).unwrap();
        assert_eq!(obj["theme"], "dark");
        assert_eq!(obj["hubDisableSignInRequired"], false);
        assert_eq!(obj["hubDisableAutoUpdate"], true);

        let _ = fs::remove_dir_all(&dir);
    }
}
