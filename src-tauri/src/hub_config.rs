//! Unity Hub 的本地配置项：免登录、禁用自动更新。
//!
//! Unity Hub 的配置优先级为：
//! `defaults → hubSettings (settings.json) → services-config.json → userData/Settings → CLI`。
//! 其中：
//! - `hubConfig.json` 只是云端拉取缓存，在 Hub 3.x 中 `LocalConfig.init()` 先调用 `setData`
//!   导致 `PollingClient.loadFromCache()` 跳过读取，且云端刷新会覆盖；
//! - `Settings`（`electron-settings`）在 Hub 3.15.x 等版本中因官方漏写 `await electronSettings.get()`
//!   导致返回的 Promise 被 `Object.assign` 忽略，直至后续版本（如 3.22+）才修复；
//! - `settings.json`（`hubSettings.init()` 通过 `electron-json-storage` 读取）在 Hub 3.15.x
//!   与 3.22+ 中均正确 `await` 加载，无需管理员权限，且不会被云端刷新覆盖。
//!
//! 开关字段：
//! - `hubDisableSignInRequired: true` —— 不需要登录也能用（启动路由直接进项目页）
//! - `hubDisableAutoUpdate: true`      —— 禁止自动更新（AutoUpdater 初始化即禁用）
//!
//! 因此本模块将两个开关**同时写入 `Settings`、`settings.json` 与 `hubConfig.json`**
//! （兼顾 Hub 3.15.x、3.22+ 与 4.x），读取时按 Hub 自身的优先级
//! （`Settings` → `settings.json` → `hubConfig.json`），并在升级自 3.0.1 时自动将
//! `Settings` 中的已有开关回填至 `settings.json`。
use std::fs;
use std::path::{Path, PathBuf};

const KEY_DISABLE_SIGNIN: &str = "hubDisableSignInRequired";
const KEY_DISABLE_UPDATE: &str = "hubDisableAutoUpdate";

fn hub_settings_path() -> PathBuf {
    crate::scanner::hub_app_data().join("Settings")
}

fn hub_settings_json_path() -> PathBuf {
    crate::scanner::hub_app_data().join("settings.json")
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
            if hub_settings_path().exists()
                || hub_settings_json_path().exists()
                || hub_config_path().exists()
            {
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

fn lookup_bool(
    sources: &[&Option<serde_json::Map<String, serde_json::Value>>],
    key: &str,
) -> Option<bool> {
    sources
        .iter()
        .find_map(|src| src.as_ref()?.get(key)?.as_bool())
}

fn read_flags_in_dir(dir: &Path) -> Option<(bool, bool)> {
    let settings = read_json_object(&dir.join("Settings"));
    let settings_json = read_json_object(&dir.join("settings.json"));
    let hub_cfg = read_json_object(&dir.join("hubConfig.json"));

    if settings.is_none() && settings_json.is_none() && hub_cfg.is_none() {
        return None;
    }

    let sources = [&settings, &settings_json, &hub_cfg];
    let signin = lookup_bool(&sources, KEY_DISABLE_SIGNIN).unwrap_or(false);
    let update = lookup_bool(&sources, KEY_DISABLE_UPDATE).unwrap_or(false);
    Some((signin, update))
}

/// 当前两个开关的实际值（按 Hub 自身优先级逐项回退：`Settings` → `settings.json` → `hubConfig.json`）。
pub fn read_flags() -> Option<(bool, bool)> {
    read_flags_in_dir(&crate::scanner::hub_app_data())
}

/// 从旧版（如 UniFree 3.0.1 仅写 `Settings`）升级时，将 `Settings` 里已配置的开关
/// 自动回填到 `settings.json`，确保 Hub 3.15.x 无需手动重拨开关即可生效。
fn sync_legacy_settings_in_dir(dir: &Path) {
    let Some(settings_obj) = read_json_object(&dir.join("Settings")) else {
        return;
    };
    let s_signin = settings_obj.get(KEY_DISABLE_SIGNIN).and_then(|v| v.as_bool());
    let s_update = settings_obj.get(KEY_DISABLE_UPDATE).and_then(|v| v.as_bool());
    if s_signin.is_none() && s_update.is_none() {
        return;
    }

    let settings_json_path = dir.join("settings.json");
    let json_obj = read_json_object(&settings_json_path);
    let j_signin = json_obj
        .as_ref()
        .and_then(|o| o.get(KEY_DISABLE_SIGNIN))
        .and_then(|v| v.as_bool());
    let j_update = json_obj
        .as_ref()
        .and_then(|o| o.get(KEY_DISABLE_UPDATE))
        .and_then(|v| v.as_bool());

    let target_signin = s_signin.or(j_signin).unwrap_or(false);
    let target_update = s_update.or(j_update).unwrap_or(false);

    let needs_sync = if settings_json_path.exists() {
        j_signin != Some(target_signin) || j_update != Some(target_update)
    } else {
        target_signin || target_update
    };

    if needs_sync {
        let _ = write_flags_to_file(&settings_json_path, target_signin, target_update, true);
    }
}

/// 从旧版（如 UniFree 3.0.1 仅写 `Settings`）升级时，将 `Settings` 里已配置的开关
/// 自动回填到 `settings.json`，确保 Hub 3.15.x 无需手动重拨开关即可生效；
/// 同时若 `app_config` 尚未记录过开关意图，则继承并持久化当前状态供后台服务兜底。
pub fn sync_and_read_flags() -> Option<(bool, bool)> {
    let dir = crate::scanner::hub_app_data();
    sync_legacy_settings_in_dir(&dir);
    let flags = read_flags_in_dir(&dir);
    if let Some((signin, update)) = flags {
        let (saved_signin, saved_update) = crate::app_config::get_hub_flags_fresh();
        if saved_signin.is_none() || saved_update.is_none() {
            let _ = crate::app_config::set_hub_flags(
                saved_signin.unwrap_or(signin),
                saved_update.unwrap_or(update),
            );
        }
    }
    flags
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
    config[KEY_DISABLE_SIGNIN] = serde_json::json!(disable_signin);
    config[KEY_DISABLE_UPDATE] = serde_json::json!(disable_update);

    let out = serde_json::to_string(&config).map_err(|e| format!("序列化失败: {e}"))?;
    fs::write(path, out).map_err(|e| format!("写入 {} 失败: {e}", path.display()))?;
    Ok(())
}

fn set_flags_in_dir(dir: &Path, disable_signin: bool, disable_update: bool) -> Result<(), String> {
    write_flags_to_file(&dir.join("Settings"), disable_signin, disable_update, true)?;
    write_flags_to_file(
        &dir.join("settings.json"),
        disable_signin,
        disable_update,
        true,
    )?;
    write_flags_to_file(
        &dir.join("hubConfig.json"),
        disable_signin,
        disable_update,
        false,
    )?;
    Ok(())
}

/// 写入两个开关（双向：false 也会写回，便于取消勾选）
///
/// 同时写入 `Settings`（Hub 3.22+ / 4.x 持久层）、`settings.json`（Hub 3.15.x / 3.x
/// `hubSettings` 持久层，规避 3.15.x 漏 `await` 忽略 `Settings` 的缺陷）以及
/// `hubConfig.json`（若存在）。
pub fn set_flags(disable_signin: bool, disable_update: bool) -> Result<String, String> {
    let settings = hub_settings_path();
    let settings_json = hub_settings_json_path();
    let hub_cfg = hub_config_path();
    let hub_dir = crate::scanner::hub_app_data();
    if !hub_dir.exists() && !settings.exists() && !settings_json.exists() && !hub_cfg.exists() {
        return Err(format!("找不到 UnityHub 数据目录：{}", hub_dir.display()));
    }

    set_flags_in_dir(&hub_dir, disable_signin, disable_update)?;
    crate::app_config::set_hub_flags(disable_signin, disable_update)?;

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

fn file_matches_flags(path: &Path, expected_signin: bool, expected_update: bool) -> bool {
    let Some(obj) = read_json_object(path) else {
        return false;
    };
    obj.get(KEY_DISABLE_SIGNIN).and_then(|v| v.as_bool()) == Some(expected_signin)
        && obj.get(KEY_DISABLE_UPDATE).and_then(|v| v.as_bool()) == Some(expected_update)
}

/// 供后台服务周期性兜底的核心逻辑：
/// - 优先使用 `desired`（来自 `UniFree/config.json` 持久化的用户意图）；
/// - 若某项为 `None`（从未通过新版 GUI 设置），则尝试从 Hub 现有配置推导；
/// - 仅当文件缺失（且至少一项为 `true`）或字段与期望值不一致时才写盘，平时零写盘、零日志。
/// 返回本次被修复的文件名列表（如 `["Settings", "settings.json", "hubConfig.json"]`）。
fn ensure_persisted_flags_in_dir(
    dir: &Path,
    desired: (Option<bool>, Option<bool>),
) -> (Vec<&'static str>, Option<(bool, bool)>) {
    if !dir.exists() {
        return (Vec::new(), None);
    }

    let disk_flags = read_flags_in_dir(dir);
    let target_signin = desired.0.or_else(|| disk_flags.map(|(s, _)| s));
    let target_update = desired.1.or_else(|| disk_flags.map(|(_, u)| u));

    let (Some(signin), Some(update)) = (target_signin, target_update) else {
        return (Vec::new(), None);
    };

    let inferred_to_save = if desired.0.is_none() || desired.1.is_none() {
        Some((signin, update))
    } else {
        None
    };

    let mut repaired = Vec::new();
    let create_if_missing = signin || update;
    for (name, create) in [
        ("Settings", create_if_missing),
        ("settings.json", create_if_missing),
        ("hubConfig.json", false),
    ] {
        let path = dir.join(name);
        if !path.exists() && !create {
            continue;
        }
        if !file_matches_flags(&path, signin, update)
            && write_flags_to_file(&path, signin, update, create).is_ok()
        {
            repaired.push(name);
        }
    }

    (repaired, inferred_to_save)
}

/// 后台服务兜底检测：若 Hub 配置文件被云端刷新、升级或重装覆盖，自动按用户设定恢复。
pub fn ensure_persisted_flags() -> Vec<&'static str> {
    let dir = crate::scanner::hub_app_data();
    let desired = crate::app_config::get_hub_flags_fresh();
    let (repaired, inferred) = ensure_persisted_flags_in_dir(&dir, desired);
    if let Some((signin, update)) = inferred {
        let _ = crate::app_config::set_hub_flags(signin, update);
    }
    repaired
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn temp_test_dir(tag: &str) -> PathBuf {
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "unifree-hub-cfg-{tag}-{}-{id}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn write_flags_preserves_other_keys_and_toggles_both_ways() {
        let dir = temp_test_dir("write");
        let path = dir.join("Settings");
        fs::write(&path, r#"{"theme":"dark"}"#).unwrap();

        write_flags_to_file(&path, true, true, true).unwrap();
        let obj = read_json_object(&path).unwrap();
        assert_eq!(obj["theme"], "dark");
        assert_eq!(obj[KEY_DISABLE_SIGNIN], true);
        assert_eq!(obj[KEY_DISABLE_UPDATE], true);

        write_flags_to_file(&path, false, true, true).unwrap();
        let obj = read_json_object(&path).unwrap();
        assert_eq!(obj["theme"], "dark");
        assert_eq!(obj[KEY_DISABLE_SIGNIN], false);
        assert_eq!(obj[KEY_DISABLE_UPDATE], true);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn set_flags_writes_settings_and_settings_json_and_existing_hub_config() {
        let dir = temp_test_dir("set-all");
        fs::write(dir.join("hubConfig.json"), r#"{"custom":1}"#).unwrap();
        fs::write(dir.join("settings.json"), r#"{"featureFlagTestOverride":true}"#).unwrap();

        set_flags_in_dir(&dir, true, false).unwrap();

        for file in ["Settings", "settings.json", "hubConfig.json"] {
            let obj = read_json_object(&dir.join(file)).unwrap();
            assert_eq!(obj[KEY_DISABLE_SIGNIN], true, "{file} signin");
            assert_eq!(obj[KEY_DISABLE_UPDATE], false, "{file} update");
        }
        assert_eq!(
            read_json_object(&dir.join("settings.json")).unwrap()["featureFlagTestOverride"],
            true
        );
        assert_eq!(
            read_json_object(&dir.join("hubConfig.json")).unwrap()["custom"],
            1
        );

        set_flags_in_dir(&dir, false, false).unwrap();
        for file in ["Settings", "settings.json", "hubConfig.json"] {
            let obj = read_json_object(&dir.join(file)).unwrap();
            assert_eq!(obj[KEY_DISABLE_SIGNIN], false, "{file} signin off");
            assert_eq!(obj[KEY_DISABLE_UPDATE], false, "{file} update off");
        }

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn read_flags_respects_priority_and_empty_settings_fallback() {
        let dir = temp_test_dir("priority");
        // Electron 启动时可能生成空的 Settings `{}`，此时应回退读取 settings.json
        fs::write(dir.join("Settings"), "{}").unwrap();
        fs::write(
            dir.join("settings.json"),
            r#"{"hubDisableSignInRequired":true,"hubDisableAutoUpdate":false}"#,
        )
        .unwrap();
        assert_eq!(read_flags_in_dir(&dir), Some((true, false)));

        // 当 Settings 显式声明 false 时，优先级高于 settings.json
        fs::write(
            dir.join("Settings"),
            r#"{"hubDisableSignInRequired":false}"#,
        )
        .unwrap();
        assert_eq!(read_flags_in_dir(&dir), Some((false, false)));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn sync_legacy_settings_backfills_settings_json_from_301() {
        let dir = temp_test_dir("sync");
        // 模拟 3.0.1 状态：只写了 Settings，没有 settings.json
        fs::write(
            dir.join("Settings"),
            r#"{"hubDisableSignInRequired":true,"hubDisableAutoUpdate":false}"#,
        )
        .unwrap();
        assert!(!dir.join("settings.json").exists());

        sync_legacy_settings_in_dir(&dir);

        let obj = read_json_object(&dir.join("settings.json")).unwrap();
        assert_eq!(obj[KEY_DISABLE_SIGNIN], true);
        assert_eq!(obj[KEY_DISABLE_UPDATE], false);

        // 两项皆 false 且不存在 settings.json 时不应多余创建
        let dir2 = temp_test_dir("sync-noop");
        fs::write(
            dir2.join("Settings"),
            r#"{"hubDisableSignInRequired":false,"hubDisableAutoUpdate":false}"#,
        )
        .unwrap();
        sync_legacy_settings_in_dir(&dir2);
        assert!(!dir2.join("settings.json").exists());

        let _ = fs::remove_dir_all(&dir);
        let _ = fs::remove_dir_all(&dir2);
    }

    #[test]
    fn ensure_persisted_flags_repairs_clobbered_or_missing_files() {
        let dir = temp_test_dir("watchdog");
        // 模拟 Hub 云端刷新把 hubConfig.json 覆盖为空对象，且 settings.json 丢失
        fs::write(dir.join("hubConfig.json"), "{}").unwrap();
        fs::write(dir.join("Settings"), r#"{"hubDisableSignInRequired":false}"#).unwrap();

        let (repaired, inferred) = ensure_persisted_flags_in_dir(&dir, (Some(true), Some(true)));
        assert_eq!(repaired, vec!["Settings", "settings.json", "hubConfig.json"]);
        assert_eq!(inferred, None);

        // 再次巡检应无任何写盘（幂等）
        let (repaired2, _) = ensure_persisted_flags_in_dir(&dir, (Some(true), Some(true)));
        assert!(repaired2.is_empty());

        // 若用户显式关闭两项，服务也尊重 false 意图
        let (repaired3, _) = ensure_persisted_flags_in_dir(&dir, (Some(false), Some(false)));
        assert_eq!(repaired3, vec!["Settings", "settings.json", "hubConfig.json"]);
        assert_eq!(read_flags_in_dir(&dir), Some((false, false)));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn ensure_persisted_flags_inherits_from_existing_hub_files_when_desired_is_none() {
        let dir = temp_test_dir("watchdog-inherit");
        // 模拟 3.0.1 升级用户未打开 GUI 直接跑后台服务
        fs::write(dir.join("Settings"), r#"{"hubDisableSignInRequired":true}"#).unwrap();

        let (repaired, inferred) = ensure_persisted_flags_in_dir(&dir, (None, None));
        assert_eq!(repaired, vec!["Settings", "settings.json"]);
        assert_eq!(inferred, Some((true, false)));

        let _ = fs::remove_dir_all(&dir);
    }
}
