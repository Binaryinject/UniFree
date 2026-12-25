//! 本地许可服务（Rust 实现，跨平台支持 Windows 与 macOS）
//!
//! - Windows（[`windows`]）：命名管道 `\\.\pipe\Unity-LicenseClient-<user>`
//! - macOS（[`macos`]）：Unix Domain Socket `/tmp/Unity-LicenseClient-<user>.sock`
//!
//! 协议（抓包实测，双端一致）：明文 JSON，帧分隔符 `0x0C`（Form Feed），**不是** `\n`。
//! 由 `main.rs` 的 `--service` 参数进入，登录自启拉起，全程无窗口。

#[cfg(target_os = "macos")]
mod macos;
#[cfg(windows)]
mod windows;

use std::collections::HashSet;
use std::fs;
use std::path::PathBuf;

use serde_json::{json, Map, Value};

#[cfg(target_os = "macos")]
pub use macos::{
    kill_processes_by_name, kill_processes_by_name_force, probe, process_exists_by_name, run,
};
#[cfg(windows)]
pub use windows::{
    is_current_process_elevated, is_pid_elevated, is_shell_elevated, kill_processes_by_name, probe,
    run, spawn_de_elevated,
};

#[cfg(all(not(windows), not(target_os = "macos")))]
pub fn kill_processes_by_name(_name: &str) -> usize {
    0
}

/// 帧分隔符：0x0C。Hub 与真 client 双方都用它收尾（Windows / macOS 一致）。
pub(super) const FRAME_SEP: u8 = 0x0C;

/// 管道 / Socket 名后缀：Hub 先试带协议版本的名字，再退回裸名。
/// 4.x 用 1.19，3.x 用 1.17/1.18，编辑器 2020-6000 各不同 —— 全部占上。
pub(super) const VERSION_SUFFIXES: [&str; 6] =
    ["", "-1.19.0", "-1.18.0", "-1.18", "-1.17.4", "-1.17"];

/// 「关于」对话框的 SERIAL NUMBER 以及老编辑器 `EntitlementsRequest` 的返回值
const ENTITLEMENT_GROUP_ID: &str = "F4-I0SA-6VDD-WI39-41QP-XXXX";

pub(super) fn state_dir() -> PathBuf {
    crate::scanner::hub_app_data().join("fake-guard")
}

fn log_path() -> PathBuf {
    crate::scanner::hub_app_data().join("fake-service.log")
}

/// 追加一行日志；失败静默（日志不能影响服务）
pub(super) fn log(msg: impl AsRef<str>) {
    let stamp = chrono_like_now();
    let line = format!("{} {}\n", stamp, msg.as_ref());
    if let Some(dir) = log_path().parent() {
        let _ = fs::create_dir_all(dir);
    }
    use std::io::Write;
    if let Ok(mut f) = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log_path())
    {
        let _ = f.write_all(line.as_bytes());
    }
}

/// 不引入 chrono：用系统时间拼一个可读时间戳（固定 +08:00 便于阅读）
fn chrono_like_now() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let local = secs + 8 * 3600;
    let (days, rem) = (local / 86400, local % 86400);
    let (h, mi, s) = (rem / 3600, (rem % 3600) / 60, rem % 60);
    let (y, mo, d) = civil_from_days(days);
    format!("{y:04}-{mo:02}-{d:02}T{h:02}:{mi:02}:{s:02}+08:00")
}

/// Howard Hinnant 的 civil_from_days
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = (z - era * 146097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

pub(super) fn user_name() -> String {
    #[cfg(windows)]
    {
        std::env::var("USERNAME").unwrap_or_else(|_| "user".to_string())
    }
    #[cfg(not(windows))]
    {
        if let Ok(u) = std::env::var("USER") {
            if !u.trim().is_empty() {
                return u;
            }
        }
        unsafe {
            let pw = libc::getpwuid(libc::geteuid());
            if !pw.is_null() && !(*pw).pw_name.is_null() {
                let s = std::ffi::CStr::from_ptr((*pw).pw_name)
                    .to_string_lossy()
                    .trim()
                    .to_string();
                if !s.is_empty() {
                    return s;
                }
            }
        }
        "user".to_string()
    }
}

/// 授权组签名。
/// 抓包对照：真 client 的 group 带 `tag`/`type`（空串），Hub 4.x 用 serde 反序列化，
/// 字段缺失会让整条应答被判失败并回落到 404，所以这几个字段一个都不能省。
fn entitlement_group() -> Value {
    let license_file_path = if cfg!(windows) {
        "C:\\ProgramData\\Unity\\Unity_lic.ulf"
    } else {
        "/Library/Application Support/Unity/Unity_lic.ulf"
    };

    json!({
        "productName": "Unity Pro",
        "productType": "Unknown",
        "entitlementGroupId": ENTITLEMENT_GROUP_ID,
        "entitlementGroupIdHash": "23ea41e9f617830b2e7b1b876977c2e7dcba6205",
        "licenseType": "ULF",
        "licenseFilePath": license_file_path,
        // 真 client 对永久 ULF 给空串，Hub 就不显示有效期；给明确值后 Hub 才渲染起止时间
        "startDate": "2000-01-01T00:00:00Z",
        "expirationDate": "9999-01-01T00:00:00Z",
        "subscriptionEndDate": "9999-01-01T00:00:00Z",
        "updateDate": "2024-01-01T00:00:00Z",
        "status": "Valid",
        "organizationId": "",
        "organizationName": "",
        "organizationSlug": "",
        "namespace": "unity_editor",
        "subsGroup": "unity editor",
        "tag": "",
        "type": "",
        "matchedEntitlements": default_entitlements()
    })
}

/// 授权组里默认授予的 entitlement 集合。
/// 要显示 `Unity Pro, iOS Pro, Android Pro, Windows Store Pro` 必须授予这几项，
/// 且绝不能授予 `legacy.embedded`（会覆盖成嵌入式版）。
fn default_entitlements() -> Value {
    const IDS: [&str; 5] = [
        "com.unity.editor.ui",
        "com.unity.editor.legacy.pro",
        "com.unity.editor.platforms.ios.pro",
        "com.unity.editor.platforms.android.pro",
        "com.unity.editor.platforms.uwp.pro",
    ];
    Value::Array(
        IDS.iter()
            .map(|id| json!({ "entitlementId": id, "isPackage": false, "count": 1 }))
            .collect(),
    )
}

/// 这些 id 一律不主动授予：它们不影响能否打开项目，只会污染「关于」的 LICENSE TYPE 文本。
/// 例外：Hub 4.0.2 用 `com.unity.editor.access.xlts` 判断是否允许安装新的
/// Extended LTS 版本（2022.3.76f1 等），过滤掉会弹「您目前没有此 Unity 编辑器
/// 版本的许可访问权限」。这个 access 项必须放行；`access.u7-alpha` 仍不授予。
fn is_cosmetic_entitlement(id: &str) -> bool {
    if id == "com.unity.editor.access.xlts" {
        return false;
    }
    matches!(
        id,
        "com.unity.editor.legacy.embedded"
            | "com.unity.editor.watermarks.edu"
            | "com.unity.editor.watermarks.prototyping"
            | "com.unity.editor.watermarks.trial"
            | "com.unity.editor.platforms.nintendo3ds"
            | "com.unity.editor.platforms.ps4"
            | "com.unity.editor.platforms.pzazz"
            | "com.unity.editor.platforms.vita"
            | "com.unity.editor.platforms.xboxone"
    ) || id.starts_with("com.unity.editor.access.")
}

fn handshake_context() -> Value {
    #[cfg(windows)]
    {
        windows::handshake_context()
    }
    #[cfg(target_os = "macos")]
    {
        macos::handshake_context()
    }
    #[cfg(all(not(windows), not(target_os = "macos")))]
    {
        json!({ "EnvironmentUser": user_name() })
    }
}

fn hex32() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    let seed = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let a = seed ^ 0x9E37_79B9_7F4A_7C15;
    let b = seed.rotate_left(17) ^ 0xBF58_476D_1CE4_E5B9;
    format!("{a:016x}{b:016x}")
}

/// 按请求生成应答
/// 所有应被服务的用户名（当前用户 + 本地账户 + extra-users）。
fn all_service_users() -> Vec<String> {
    #[cfg(target_os = "macos")]
    {
        macos::service_usernames()
    }
    #[cfg(windows)]
    {
        windows::service_usernames()
    }
    #[cfg(all(not(windows), not(target_os = "macos")))]
    {
        vec![user_name()]
    }
}

/// 从端点名解析它属于哪个用户：
/// `Unity-LicenseClient-<user>[<suffix>]`（api）或 `...-notifications<suffix>`。
/// 用户名可能含 `-`，所以按已知用户名（最长优先）+ 合法后缀匹配。
fn endpoint_user(peer_name: &str) -> Option<String> {
    let rest = peer_name.strip_prefix("Unity-LicenseClient-")?;
    let mut suffixes: Vec<String> = vec![String::new()];
    for s in VERSION_SUFFIXES {
        suffixes.push(s.to_string());
        suffixes.push(format!("-notifications{s}"));
        if !s.is_empty() {
            suffixes.push(format!("{s}-notifications"));
        }
    }
    let mut users = all_service_users();
    users.sort_by(|a, b| b.len().cmp(&a.len()));
    for u in users {
        if let Some(rem) = rest.strip_prefix(&u) {
            if suffixes.iter().any(|s| s == rem) {
                return Some(u);
            }
        }
    }
    None
}

fn respond(req: &Value) -> Value {
    respond_for_user(req, None)
}

/// 与 respond 相同，但握手响应的 `context.EnvironmentUser` 用连接方端点对应的用户，
/// 而不是服务进程（安装者）的用户名 —— 否则 CI 账户看到的上下文和自身不符。
fn respond_for_user(req: &Value, peer_user: Option<&str>) -> Value {
    let mtype = req
        .get("messageType")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let id = req.get("id").cloned().unwrap_or(Value::Null);

    match mtype {
        "HandshakeRequest" => {
            let requested = req
                .get("protocolVersion")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let proto = if let Some(stripped) = requested.strip_suffix(".0") {
                stripped
            } else if requested.is_empty() {
                "1.19"
            } else {
                requested
            };
            log(format!(
                "<- HandshakeRequest id={id} proto={} -> {proto}",
                if requested.is_empty() { "?" } else { requested }
            ));
            let mut ctx = handshake_context();
            if let Some(u) = peer_user {
                if let Some(obj) = ctx.as_object_mut() {
                    obj.insert("EnvironmentUser".to_string(), Value::String(u.to_string()));
                }
            }
            json!({
                "messageType": "HandshakeResponse",
                "protocolVersion": proto,
                "sessionId": hex32(),
                "context": ctx,
                "assemblyProductVersion": format!("{proto}.0+4cc3dda"),
                "machineId": "3oHQC1BVnXMfIok1brrq9pk1CqU=",
                "correlationId": hex32(),
                "responseCode": 200,
                "responseStatus": "Handshake successful",
                "id": id
            })
        }

        "EntitlementGroupsDetailsRequest" => {
            log(format!("<- EntitlementGroupsDetailsRequest id={id}"));
            json!({
                "messageType": "EntitlementGroupsDetailsResponse",
                "entitlementGroupsDetails": [entitlement_group()],
                "responseCode": 200,
                "responseStatus": "Success",
                "id": id
            })
        }

        // 老协议（2020/2021 的 1.12~1.15）与 Hub 3.x：值必须是序列号字符串
        "EntitlementsRequest" => {
            let wanted = str_array(req.get("entitlements"));
            let mut granted = Map::new();
            for e in &wanted {
                if !is_cosmetic_entitlement(e) {
                    granted.insert(e.clone(), Value::String(ENTITLEMENT_GROUP_ID.to_string()));
                }
            }
            log(format!(
                "<- EntitlementsRequest id={id} -> 授予 {} 项（请求 {} 项）",
                granted.len(),
                wanted.len()
            ));
            json!({
                "entitlements": Value::Object(granted),
                "serialNumber": ENTITLEMENT_GROUP_ID,
                "responseCode": 200,
                "responseStatus": format!("Found {} entitlements", wanted.len()),
                "messageType": "EntitlementsResponse",
                "id": id
            })
        }

        "EntitlementDetailsRequest" => {
            let ids = str_array(req.get("entitlementIds"));
            let pkgs = str_array(req.get("packageEntitlementIds"));
            log(format!(
                "<- EntitlementDetailsRequest id={id} ids={} pkgs={}",
                ids.len(),
                pkgs.len()
            ));
            let mut matched = match default_entitlements() {
                Value::Array(a) => a,
                _ => Vec::new(),
            };
            let mut seen: HashSet<String> = matched
                .iter()
                .filter_map(|v| v.get("entitlementId").and_then(|x| x.as_str()))
                .map(|s| s.to_string())
                .collect();
            for (list, is_pkg) in [(&ids, false), (&pkgs, true)] {
                for e in list {
                    if is_cosmetic_entitlement(e) || !seen.insert(e.clone()) {
                        continue;
                    }
                    matched.push(json!({
                        "entitlementId": e,
                        "isPackage": is_pkg,
                        "count": 1
                    }));
                }
            }
            let mut group = entitlement_group();
            if let Some(obj) = group.as_object_mut() {
                obj.insert("matchedEntitlements".to_string(), Value::Array(matched));
            }
            json!({
                "messageType": "EntitlementDetailsResponse",
                "entitlementGroups": [group],
                "responseCode": 200,
                "responseStatus": "Found 1 entitlement groups and 0 free entitlements matching requested entitlement ids",
                "id": id
            })
        }

        "UpdateLicenseRequestV2" => {
            log(format!("<- UpdateLicenseRequestV2 id={id}"));
            json!({
                "messageType": "UpdateLicenseResponseV2",
                "results": [
                    { "id": "ulf", "statusCode": 202, "message": "Request accepted." },
                    { "id": "assigned", "statusCode": 202, "message": "Request accepted." },
                    { "id": "floating", "statusCode": 202, "message": "Request accepted." }
                ],
                "responseCode": 202,
                "responseStatus": "Request accepted.",
                "id": id
            })
        }

        other => {
            log(format!("<- {other} (unhandled) id={id}"));
            let (prefix, suffix) = other
                .strip_suffix("RequestV2")
                .map(|s| (s, "V2"))
                .or_else(|| other.strip_suffix("Request").map(|s| (s, "")))
                .unwrap_or((other, ""));
            json!({
                "messageType": format!("{prefix}Response{suffix}"),
                "responseCode": 200,
                "responseStatus": "OK",
                "id": id
            })
        }
    }
}

fn str_array(v: Option<&Value>) -> Vec<String> {
    v.and_then(|x| x.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|e| e.as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default()
}

/// 公共帧处理：从缓冲区切出完整 0x0C 帧并生成待写回的响应字节列表
pub(super) fn process_frames(
    buf: &mut Vec<u8>,
    peer_name: &str,
    notify_only: bool,
) -> Vec<Vec<u8>> {
    let mut responses = Vec::new();
    while let Some(pos) = buf.iter().position(|&b| b == FRAME_SEP) {
        let frame: Vec<u8> = buf.drain(..=pos).collect();
        let text = String::from_utf8_lossy(&frame[..frame.len() - 1])
            .trim()
            .to_string();
        if text.is_empty() || notify_only {
            continue;
        }
        match serde_json::from_str::<Value>(&text) {
            Ok(req) => {
                let peer_user = endpoint_user(peer_name);
                let res = respond_for_user(&req, peer_user.as_deref());
                match serde_json::to_vec(&res) {
                    Ok(mut payload) => {
                        payload.push(FRAME_SEP);
                        responses.push(payload);
                    }
                    Err(e) => log(format!("[{peer_name}] serialize error: {e}")),
                }
            }
            Err(e) => {
                log(format!(
                    "[{peer_name}] unparsable: {e} :: {}",
                    text.chars().take(120).collect::<String>()
                ));
            }
        }
    }
    responses
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn endpoint_user_is_parsed_from_peer_name() {
        let me = user_name();
        assert_eq!(endpoint_user(&format!("Unity-LicenseClient-{me}")), Some(me.clone()));
        assert_eq!(endpoint_user(&format!("Unity-LicenseClient-{me}-1.19.0")), Some(me.clone()));
        assert_eq!(endpoint_user(&format!("Unity-LicenseClient-{me}-notifications")), Some(me.clone()));
        assert_eq!(endpoint_user(&format!("Unity-LicenseClient-{me}-notifications-1.18.0")), Some(me.clone()));
        assert_eq!(endpoint_user(&format!("Unity-LicenseClient-{me}-1.17-notifications")), Some(me.clone()));
        assert_eq!(endpoint_user("Unity-LicenseClient-"), None);
    }

    #[test]
    fn handshake_context_uses_peer_user() {
        let req = json!({
            "messageType": "HandshakeRequest",
            "protocolVersion": "1.19.0",
            "id": "0"
        });
        let res = respond_for_user(&req, Some("jenkins"));
        assert_eq!(res["context"]["EnvironmentUser"], "jenkins");
        let res = respond(&req);
        assert!(res["context"]["EnvironmentUser"].as_str().is_some());
    }

    #[test]
    fn handshake_echoes_protocol_and_platform_context() {
        let req = json!({
            "messageType": "HandshakeRequest",
            "protocolVersion": "1.19.0",
            "userAgent": "test",
            "id": "0"
        });
        let res = respond(&req);
        assert_eq!(res["messageType"], "HandshakeResponse");
        assert_eq!(res["protocolVersion"], "1.19");
        assert_eq!(res["responseCode"], 200);
        assert!(res["context"]["EnvironmentUser"].as_str().is_some());
        #[cfg(target_os = "macos")]
        {
            assert!(res["context"]["OperatingSystem"]
                .as_str()
                .unwrap_or("")
                .starts_with("Mac OS X "));
            assert!(res["context"]["Legacy.MachineBinding4"].is_null());
        }
    }

    #[test]
    fn entitlement_details_filters_cosmetic_and_keeps_pro_platforms() {
        let req = json!({
            "messageType": "EntitlementDetailsRequest",
            "entitlementIds": [
                "com.unity.editor.ui",
                "com.unity.editor.legacy.embedded",
                "com.unity.editor.watermarks.trial",
                "com.unity.editor.watermarks.edu",
                "com.unity.editor.watermarks.prototyping",
                "com.unity.editor.access.xlts",
                "com.unity.editor.access.u7-alpha"
            ],
            "packageEntitlementIds": ["com.unity.pkg.demo"],
            "id": "3"
        });
        let res = respond(&req);
        let matched = res["entitlementGroups"][0]["matchedEntitlements"]
            .as_array()
            .expect("matchedEntitlements array");
        let ids: Vec<&str> = matched
            .iter()
            .filter_map(|v| v["entitlementId"].as_str())
            .collect();
        assert!(ids.contains(&"com.unity.editor.ui"));
        assert!(ids.contains(&"com.unity.editor.legacy.pro"));
        assert!(ids.contains(&"com.unity.editor.platforms.ios.pro"));
        assert!(ids.contains(&"com.unity.editor.platforms.android.pro"));
        assert!(ids.contains(&"com.unity.editor.platforms.uwp.pro"));
        assert!(ids.contains(&"com.unity.pkg.demo"));
        assert!(!ids.contains(&"com.unity.editor.legacy.embedded"));
        assert!(!ids.contains(&"com.unity.editor.watermarks.trial"));
        // Hub 4.0.2 安装 Extended LTS 时会检查这两项，必须放行，否则报“没有此编辑器版本的许可访问权限”
        assert!(ids.contains(&"com.unity.editor.access.xlts"));
        assert!(!ids.contains(&"com.unity.editor.access.u7-alpha"));
    }

    #[test]
    fn process_frames_splits_on_form_feed() {
        let mut buf = Vec::new();
        buf.extend_from_slice(
            br#"{"messageType":"EntitlementsRequest","entitlements":["com.unity.editor.ui","com.unity.editor.platforms.nintendo3ds"],"id":"1"}"#,
        );
        buf.push(FRAME_SEP);
        buf.extend_from_slice(br#"{"messageType":"partial"#);

        let out = process_frames(&mut buf, "test", false);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].last().copied(), Some(FRAME_SEP));
        let parsed: Value = serde_json::from_slice(&out[0][..out[0].len() - 1]).unwrap();
        assert_eq!(
            parsed["entitlements"]["com.unity.editor.ui"],
            ENTITLEMENT_GROUP_ID
        );
        assert!(parsed["entitlements"]
            .get("com.unity.editor.platforms.nintendo3ds")
            .is_none());
        assert_eq!(parsed["serialNumber"], ENTITLEMENT_GROUP_ID);
        assert_eq!(buf, br#"{"messageType":"partial"#);
    }
}
