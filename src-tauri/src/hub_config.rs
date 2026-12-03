//! Unity Hub 的本地配置项：免登录、禁用自动更新。
//!
//! Hub 会读 `%APPDATA%\UnityHub\hubConfig.json`，其中：
//! - `hubDisableSignInRequired: true` —— 不需要登录也能用（项目列表/编辑器可正常进入）
//! - `hubDisableAutoUpdate: true`      —— 不自动升级 Hub（4.x 日志会打
//!   `updater: auto update disabled by this deployment (hubDisableAutoUpdate)`）
//!
//! 这两个键与"许可"无关，是纯粹的 Hub 行为开关，和假 licensing client 互不影响。
use std::fs;

fn hub_config_path() -> std::path::PathBuf {
    crate::scanner::hub_app_data().join("hubConfig.json")
}

/// `patched`（两项都开）/ `partial` / `original`（两项都关）/ `not_found` / `unknown`
pub fn status() -> String {
    match read_flags() {
        None => {
            if hub_config_path().exists() {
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

/// 当前两个开关的实际值；文件缺失或解析失败返回 None
pub fn read_flags() -> Option<(bool, bool)> {
    let content = fs::read_to_string(hub_config_path()).ok()?;
    let config: serde_json::Value = serde_json::from_str(&content).ok()?;
    let signin = config
        .get("hubDisableSignInRequired")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let update = config
        .get("hubDisableAutoUpdate")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    Some((signin, update))
}

/// 写入两个开关（双向：false 也会写回，便于取消勾选）
pub fn set_flags(disable_signin: bool, disable_update: bool) -> Result<String, String> {
    let path = hub_config_path();
    if !path.exists() {
        return Err(format!("找不到 hubConfig.json：{}", path.display()));
    }

    let content = fs::read_to_string(&path).map_err(|e| format!("读取 hubConfig.json 失败: {e}"))?;
    let mut config: serde_json::Value =
        serde_json::from_str(&content).map_err(|e| format!("解析 hubConfig.json 失败: {e}"))?;

    config["hubDisableSignInRequired"] = serde_json::json!(disable_signin);
    config["hubDisableAutoUpdate"] = serde_json::json!(disable_update);

    let out = serde_json::to_string(&config).map_err(|e| format!("序列化失败: {e}"))?;
    fs::write(&path, out).map_err(|e| format!("写入 hubConfig.json 失败: {e}"))?;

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
