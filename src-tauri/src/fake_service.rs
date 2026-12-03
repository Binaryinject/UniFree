//! 本地许可服务（Rust 实现，跨平台支持 Windows 与 macOS）
//!
//! - Windows：在 `\\.\pipe\Unity-LicenseClient-<user>` 上冒充 Unity 自带的 licensing client
//! - macOS：在 `/tmp/Unity-LicenseClient-<user>.sock` 上冒充 Unity 自带的 licensing client
//!
//! 对 Hub / 编辑器的授权查询直接回「已授权」。不修改任何 Unity 文件，不需要 ULF。
//!
//! 协议（抓包实测，Windows / macOS 一致）：明文 JSON，帧分隔符是 `0x0C`（Form Feed），**不是** `\n`。
//! 用 `\n` 分帧时 Hub 永远等不到帧结束，直接判 `EndpointDisconnected`。
//!
//! 消息：
//!   HandshakeRequest                -> HandshakeResponse
//!   EntitlementGroupsDetailsRequest -> EntitlementGroupsDetailsResponse
//!   EntitlementsRequest             -> EntitlementsResponse            (Hub 3.x 独有)
//!   EntitlementDetailsRequest       -> EntitlementDetailsResponse      (Hub 4.x / 编辑器)
//!   UpdateLicenseRequestV2          -> UpdateLicenseResponseV2
//!
//! 由 `main.rs` 的 `--service` 参数进入，登录自启拉起，全程无窗口。

use std::collections::HashSet;
use std::fs;
use std::path::PathBuf;
use std::thread;
use std::time::Duration;

use serde_json::{json, Map, Value};

#[cfg(windows)]
use std::ffi::OsStr;
#[cfg(windows)]
use std::os::windows::ffi::OsStrExt;
#[cfg(windows)]
use windows::core::PCWSTR;
#[cfg(windows)]
use windows::Win32::Foundation::{CloseHandle, GetLastError, ERROR_PIPE_CONNECTED, HANDLE};
#[cfg(windows)]
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FlushFileBuffers, ReadFile, WriteFile, FILE_ATTRIBUTE_NORMAL, FILE_GENERIC_READ,
    FILE_GENERIC_WRITE, FILE_SHARE_NONE, OPEN_ALWAYS, PIPE_ACCESS_DUPLEX,
};
#[cfg(windows)]
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
#[cfg(windows)]
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_BYTE, PIPE_TYPE_BYTE,
    PIPE_UNLIMITED_INSTANCES, PIPE_WAIT,
};
#[cfg(windows)]
use windows::Win32::System::Threading::{OpenProcess, TerminateProcess, PROCESS_TERMINATE};

/// 帧分隔符：0x0C。Hub 与真 client 双方都用它收尾（Windows / macOS 一致）。
const FRAME_SEP: u8 = 0x0C;

/// Windows 真 licensing client 的进程名（WindowsApps 里那个）
#[cfg(windows)]
const REAL_CLIENT_EXE: &str = "Unity.Licensing.Client.exe";

/// macOS 真 licensing client 的可执行文件名（含 2.x 遗留包装脚本使用的 `.real`）
#[cfg(target_os = "macos")]
const REAL_CLIENT_NAMES: [&str; 2] = ["Unity.Licensing.Client", "Unity.Licensing.Client.real"];

/// 管道 / Socket 名后缀：Hub 先试带协议版本的名字，再退回裸名。
/// 4.x 用 1.19，3.x 用 1.17/1.18，编辑器 2020-6000 各不同 —— 全部占上。
const VERSION_SUFFIXES: [&str; 6] = ["", "-1.19.0", "-1.18.0", "-1.18", "-1.17.4", "-1.17"];

#[cfg(windows)]
fn to_wide(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain(std::iter::once(0)).collect()
}

// Windows 管道的安全描述符：与 Unity 真 client 一致，交给系统默认 DACL
// （创建者 + SYSTEM + Administrators）。
// 关键前提是服务进程以 asInvoker 运行 —— 提权进程的 High 完整性级别会让
// 普通权限的 Hub 连不上，那种情况下即使显式写 DACL 也没用。
// 曾经尝试过的写法（保留说明，勿轻易重试）：
//   D:P(A;;GA;;;WD)(A;;GA;;;SY)(A;;GA;;;BA)(A;;GA;;;IU)  -> 默认 DACL 已够用
//   …S:(ML;;NW;;;ME)                                      -> 非提权进程无 SeSecurityPrivilege，整份 SD 会被拒

fn appdata_hub() -> PathBuf {
    crate::scanner::hub_app_data()
}

fn state_dir() -> PathBuf {
    appdata_hub().join("fake-guard")
}

fn log_path() -> PathBuf {
    appdata_hub().join("fake-service.log")
}

/// 追加一行日志；失败静默（日志不能影响服务）
fn log(msg: impl AsRef<str>) {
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

/// 不引入 chrono：用系统时间拼一个可读的本地时间戳
fn chrono_like_now() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    // 转成本地时间（+8 只为显示方便，日志不需要精确时区）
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

fn user_name() -> String {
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

#[cfg(windows)]
fn computer_name() -> String {
    std::env::var("COMPUTERNAME").unwrap_or_else(|_| "DESKTOP".to_string())
}

#[cfg(target_os = "macos")]
fn macos_raw_hostname() -> String {
    let mut buf = [0u8; 256];
    let rc = unsafe { libc::gethostname(buf.as_mut_ptr().cast(), buf.len()) };
    if rc == 0 {
        let len = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
        let name = String::from_utf8_lossy(&buf[..len]).trim().to_string();
        if !name.is_empty() {
            return name;
        }
    }
    "Mac.local".to_string()
}

#[cfg(target_os = "macos")]
fn run_cmd_trimmed(program: &str, args: &[&str]) -> Option<String> {
    let out = std::process::Command::new(program).args(args).output().ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (!text.is_empty()).then_some(text)
}

#[cfg(target_os = "macos")]
fn parse_ioreg_string(ioreg_out: &str, key: &str) -> Option<String> {
    let needle = format!("\"{key}\"");
    for line in ioreg_out.lines() {
        if let Some(pos) = line.find(&needle) {
            let rest = &line[pos + needle.len()..];
            let eq = rest.find('=')?;
            let after_eq = rest[eq + 1..].trim();
            if let Some(stripped) = after_eq.strip_prefix('"') {
                if let Some(end) = stripped.find('"') {
                    return Some(stripped[..end].to_string());
                }
            }
        }
    }
    None
}

#[cfg(target_os = "macos")]
fn macos_en0_mac() -> Option<String> {
    let out = run_cmd_trimmed("/sbin/ifconfig", &["en0"])?;
    for line in out.lines() {
        let trimmed = line.trim();
        if let Some(mac) = trimmed.strip_prefix("ether ") {
            let mac = mac.split_whitespace().next()?.trim();
            if !mac.is_empty() {
                return Some(mac.to_string());
            }
        }
    }
    None
}

#[cfg(target_os = "macos")]
fn macos_system_language() -> String {
    if let Some(raw) = run_cmd_trimmed("/usr/bin/defaults", &["read", "-g", "AppleLocale"]) {
        // 形如 zh_CN / en_US@rg=cnzzzz -> zh-CN / en-US
        let base = raw.split('@').next().unwrap_or(&raw).trim();
        if !base.is_empty() {
            return base.replace('_', "-");
        }
    }
    if let Ok(lang) = std::env::var("LANG") {
        let base = lang.split('.').next().unwrap_or(&lang).trim();
        if !base.is_empty() && base != "C" && base != "POSIX" {
            return base.replace('_', "-");
        }
    }
    "en-US".to_string()
}

#[cfg(target_os = "macos")]
fn macos_os_numeric(ver: &str) -> String {
    let mut parts = ver.split('.').filter_map(|p| p.parse::<u32>().ok());
    let major = parts.next().unwrap_or(15);
    let minor = parts.next().unwrap_or(0);
    let patch = parts.next().unwrap_or(0);
    format!("{major}{minor:02}{patch:02}")
}

/// 授权组签名。
/// 抓包对照：真 client 的 group 带 `tag`/`type`（空串），Hub 4.x 用 serde 反序列化，
/// 字段缺失会让整条应答被判失败并回落到 404，所以这几个字段一个都不能省。
///
/// `entitlementGroupId` 会原样出现在「关于」对话框的 SERIAL NUMBER 上，所以必须是
/// `F4-XXXX-...` 这种序号格式；曾经填过 Base64（真 EntitlementLicense.xml 里的
/// EntitlementGroup Id），结果 SERIAL NUMBER 变成一长串 Base64，且 LICENSE TYPE 不变。
fn entitlement_group() -> Value {
    let license_file_path = if cfg!(windows) {
        "C:\\ProgramData\\Unity\\Unity_lic.ulf"
    } else {
        "/Library/Application Support/Unity/Unity_lic.ulf"
    };

    json!({
        "productName": "Unity Pro",
        "productType": "Unknown",
        "entitlementGroupId": "F4-I0SA-6VDD-WI39-41QP-XXXX",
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
        // 真 client 这两个字段是空串（见 ipc-dump.log）；填 "UnityPro"/"EDITOR" 会让编辑器
        // 走不同的 license 归类分支，反而拿不到 legacy.pro 的能力
        "tag": "",
        "type": "",
        "matchedEntitlements": default_entitlements()
    })
}

/// 授权组里默认授予的 entitlement 集合。
/// Hub 4.x 的 checkEntitlements 是从 group 的 matchedEntitlements 反推"这个组能用什么"，
/// 只回响应请求里问到的那几个 id 不够 —— 未列出的能力会被判 not entitled。
///
/// **「关于」对话框的 LICENSE TYPE 文本由这组 id 决定**（反编译 `Unity.dll` 得到，
/// 函数 `sub_180E308A0` 遍历一张 `off_184C5E2E0..0x184C5E440` 的描述符表，
/// 每个描述符指向一个 entitlement id，命中就追加固定文本）：
///
/// | entitlement id                          | 追加的文本                      |
/// |-----------------------------------------|---------------------------------|
/// | com.unity.editor.legacy.pro             | `Unity Pro`                     |
/// | com.unity.editor.legacy.embedded        | `Unity for Embedded Systems`    |
/// | com.unity.editor.platforms.{ios,android,uwp}.pro | `, iOS Pro` / `, Android Pro` / `, Windows Store Pro` |
/// | com.unity.editor.watermarks.prototyping | `\nNot for release`             |
/// | com.unity.editor.watermarks.edu         | `\nFor educational use only`    |
/// | com.unity.editor.watermarks.trial       | ` (Trial)`                      |
///
/// 所以：要显示 `Unity Pro` 必须授予 **`com.unity.editor.legacy.pro`**；
/// 一旦授予 `legacy.embedded` 就会被覆盖成嵌入式版本（该分支写在 legacy.pro 之后）。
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

/// 这些 id 一律不主动授予：它们不影响能否打开项目，只会让编辑器在 splash 上
/// 追加 "Not for release" / "For educational use only" 之类的非正式标记。
fn is_cosmetic_entitlement(id: &str) -> bool {
    // 注意：这里**不能**按 `platforms.` 前缀一刀切，因为 platforms.{ios,android,uwp}.pro
    // 正是 "iOS Pro" / "Android Pro" / "Windows Store Pro" 的来源，必须放行。
    matches!(
        id,
        // 会把 LICENSE TYPE 覆盖成嵌入式版（分支写在 legacy.pro 之后）
        "com.unity.editor.legacy.embedded"
            // 追加 "\nFor educational use only"
            | "com.unity.editor.watermarks.edu"
            // 追加 "\nNot for release"
            | "com.unity.editor.watermarks.prototyping"
            // 追加 " (Trial)"
            | "com.unity.editor.watermarks.trial"
            // 老编辑器（2020/2021）会把这些平台并进 LICENSE TYPE，
            // 例如授予后就多出 ", Nintendo 3DS"。现代版本不再需要它们。
            | "com.unity.editor.platforms.nintendo3ds"
            | "com.unity.editor.platforms.ps4"
            | "com.unity.editor.platforms.pzazz"
            | "com.unity.editor.platforms.vita"
            | "com.unity.editor.platforms.xboxone"
    ) || id.starts_with("com.unity.editor.access.")
}

/// 握手上下文：Hub 会和自己采集的机器信息比对，所以本机可读的值要真实
fn handshake_context() -> Value {
    #[cfg(windows)]
    {
        let cpu_count = thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(8)
            .to_string();
        json!({
            "DeviceName": computer_name(),
            "DeviceModel": "MS-7C96 (Micro-Star International Co., Ltd.)",
            "PhysicalMemoryMB": "32149",
            "SystemLanguageISO": "zh-CN",
            "ProcessorCount": cpu_count,
            "ProcessorType": "AMD Ryzen 5 5600G with Radeon Graphics ",
            "OperatingSystem": "Windows 11 (10.0.26300) 64bit",
            "OperatingSystemNumeric": "1000",
            "Legacy.MachineBinding1": "00330-80000-00000-AA074",
            "Legacy.MachineBinding2": "00000_00_000000_00.2",
            "Legacy.MachineBinding4": "VG8gYmUgZmlsbGVkIGJ5IE8uRS5NLg==",
            "Legacy.MachineBinding5": "d8:43:ae:2d:b3:66",
            "EnvironmentUser": user_name(),
            "EnvironmentDomain": computer_name(),
            "EnvironmentHostname": computer_name()
        })
    }

    #[cfg(target_os = "macos")]
    {
        use std::sync::OnceLock;
        static CACHED: OnceLock<Value> = OnceLock::new();
        CACHED
            .get_or_init(|| {
                let raw_host = macos_raw_hostname();
                let short_host = raw_host
                    .strip_suffix(".local")
                    .unwrap_or(&raw_host)
                    .to_string();
                let device_model =
                    run_cmd_trimmed("/usr/sbin/sysctl", &["-n", "hw.model"])
                        .unwrap_or_else(|| "Mac".to_string());
                let mem_mb = run_cmd_trimmed("/usr/sbin/sysctl", &["-n", "hw.memsize"])
                    .and_then(|s| s.parse::<u64>().ok())
                    .map(|b| (b / (1024 * 1024)).to_string())
                    .unwrap_or_else(|| "16384".to_string());
                let cpu_count = thread::available_parallelism()
                    .map(|n| n.get())
                    .unwrap_or(8)
                    .to_string();
                let cpu_type =
                    run_cmd_trimmed("/usr/sbin/sysctl", &["-n", "machdep.cpu.brand_string"])
                        .unwrap_or_else(|| "Apple Silicon".to_string());
                let os_ver = run_cmd_trimmed("/usr/bin/sw_vers", &["-productVersion"])
                    .unwrap_or_else(|| "15.0.0".to_string());
                let ioreg = run_cmd_trimmed(
                    "/usr/sbin/ioreg",
                    &["-rd1", "-c", "IOPlatformExpertDevice"],
                )
                .unwrap_or_default();
                let binding1 = parse_ioreg_string(&ioreg, "IOPlatformUUID")
                    .unwrap_or_else(|| "00000000-0000-0000-0000-000000000000".to_string());
                let binding2 = parse_ioreg_string(&ioreg, "IOPlatformSerialNumber")
                    .unwrap_or_else(|| "C02000000000".to_string());
                let binding5 = macos_en0_mac().unwrap_or_else(|| "00:00:00:00:00:00".to_string());

                json!({
                    "DeviceName": raw_host,
                    "DeviceModel": device_model,
                    "PhysicalMemoryMB": mem_mb,
                    "SystemLanguageISO": macos_system_language(),
                    "ProcessorCount": cpu_count,
                    "ProcessorType": cpu_type,
                    "OperatingSystem": format!("Mac OS X {os_ver}"),
                    "OperatingSystemNumeric": macos_os_numeric(&os_ver),
                    "Legacy.MachineBinding1": binding1,
                    "Legacy.MachineBinding2": binding2,
                    "Legacy.MachineBinding4": Value::Null,
                    "Legacy.MachineBinding5": binding5,
                    "EnvironmentUser": user_name(),
                    "EnvironmentDomain": short_host,
                    "EnvironmentHostname": short_host
                })
            })
            .clone()
    }

    #[cfg(all(not(windows), not(target_os = "macos")))]
    {
        json!({
            "EnvironmentUser": user_name()
        })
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
fn respond(req: &Value) -> Value {
    let mtype = req
        .get("messageType")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let id = req.get("id").cloned().unwrap_or(Value::Null);

    match mtype.as_str() {
        "HandshakeRequest" => {
            // 回显请求的协议版本（去掉末尾 .0），这样 3.x(1.17/1.18) 和 4.x(1.19) 共用一份实现
            let requested = req
                .get("protocolVersion")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let proto = if let Some(stripped) = requested.strip_suffix(".0") {
                stripped.to_string()
            } else if requested.is_empty() {
                "1.19".to_string()
            } else {
                requested.clone()
            };
            log(format!(
                "<- HandshakeRequest id={id} proto={} -> {proto}",
                if requested.is_empty() { "?" } else { &requested }
            ));
            json!({
                "messageType": "HandshakeResponse",
                "protocolVersion": proto,
                "sessionId": hex32(),
                "context": handshake_context(),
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

        // 老协议（2020/2021 的 licensing client 1.12~1.15 走这条），`entitlements`
        // 是 `{ id: 值 }` 的 map，而**值本身**就是老编辑器「关于」里的 Serial number：
        // 早期这里塞 `true` 就直接显示 `Serial number: true`，塞对象则显示为空。
        // 所以值必须是字符串（序列号）。3.x 是 Electron，`if (entitlements[id])`
        // 对非空字符串同样为真，两边都成立。
        "EntitlementsRequest" => {
            let wanted: Vec<String> = str_array(req.get("entitlements"));
            let serial = entitlement_group()["entitlementGroupId"]
                .as_str()
                .unwrap_or_default()
                .to_string();
            let mut granted = Map::new();
            for e in &wanted {
                if is_cosmetic_entitlement(e) {
                    continue;
                }
                granted.insert(e.clone(), Value::String(serial.clone()));
            }
            log(format!(
                "<- EntitlementsRequest id={id} -> 授予 {} 项（请求 {} 项）",
                granted.len(),
                wanted.len()
            ));
            json!({
                "entitlements": Value::Object(granted),
                // 老编辑器把顶层 serialNumber 直接打进「关于」的 Serial number 行
                "serialNumber": entitlement_group()["entitlementGroupId"].clone(),
                "responseCode": 200,
                "responseStatus": format!("Found {} entitlements", wanted.len()),
                "messageType": "EntitlementsResponse",
                "id": id
            })
        }

        "EntitlementDetailsRequest" => {
            let ids: Vec<String> = str_array(req.get("entitlementIds"));
            let pkgs: Vec<String> = str_array(req.get("packageEntitlementIds"));
            log(format!(
                "<- EntitlementDetailsRequest id={id} ids={} pkgs={}",
                ids.len(),
                pkgs.len()
            ));
            // packageEntitlementIds 也要授予，否则编辑器报
            // "The following packages were not registered (reason: failed entitlement check)"
            // 注意是「追加」而不是「覆盖」：Hub 只问 xlts / u7-alpha，覆盖会把
            // com.unity.editor.ui 之类的基础能力从组里抹掉，随后被判 not entitled。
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
                    // 编辑器会把 matchedEntitlements 印在 splash 的 LICENSE TYPE 上，
                    // access.* / watermarks.* 只会加噪音（"Not for release" 之类），
                    // Hub 授权判定只认 com.unity.editor.ui，所以这些不回。
                    if is_cosmetic_entitlement(e) {
                        continue;
                    }
                    if !seen.insert(e.clone()) {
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
            // 未识别类型：给一个成功的通用回包，避免 Hub 卡住
            log(format!("<- {other} (unhandled) id={id}"));
            let base = other
                .strip_suffix("RequestV2")
                .map(|s| (s.to_string(), "V2"))
                .or_else(|| other.strip_suffix("Request").map(|s| (s.to_string(), "")))
                .unwrap_or((other.to_string(), ""));
            json!({
                "messageType": format!("{}Response{}", base.0, base.1),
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
                .filter_map(|e| e.as_str().map(|s| s.to_string()))
                .collect()
        })
        .unwrap_or_default()
}

/// 公共帧处理：从缓冲区切出完整 0x0C 帧并生成待写回的响应字节列表
fn process_frames(buf: &mut Vec<u8>, peer_name: &str, notify_only: bool) -> Vec<Vec<u8>> {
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
                let res = respond(&req);
                match serde_json::to_vec(&res) {
                    Ok(mut payload) => {
                        payload.push(FRAME_SEP);
                        responses.push(payload);
                    }
                    Err(e) => {
                        log(format!("[{peer_name}] serialize error: {e}"));
                    }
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

// ===========================================================================
// Windows 后端：Named Pipe + ToolHelp32 + FILE_SHARE_NONE 锁
// ===========================================================================

#[cfg(windows)]
fn pipe_server(name: String, notify_only: bool) {
    let full = format!(r"\\.\pipe\{name}");
    let wide = to_wide(OsStr::new(&full));
    let mut logged_ready = false;

    loop {
        let handle = unsafe {
            CreateNamedPipeW(
                PCWSTR(wide.as_ptr()),
                PIPE_ACCESS_DUPLEX,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT,
                PIPE_UNLIMITED_INSTANCES,
                65536,
                65536,
                0,
                None,
            )
        };
        if handle.is_invalid() {
            let err = unsafe { GetLastError() };
            log(format!("create pipe {name} failed: {}", err.0));
            thread::sleep(Duration::from_secs(2));
            continue;
        }

        let connected = unsafe { ConnectNamedPipe(handle, None) };
        if connected.is_err() {
            let err = unsafe { GetLastError() };
            // 客户端在我们 ConnectNamedPipe 之前就接上了，也算成功
            if err != ERROR_PIPE_CONNECTED {
                unsafe {
                    let _ = CloseHandle(handle);
                }
                thread::sleep(Duration::from_millis(200));
                continue;
            }
        }

        if !logged_ready {
            log(format!("listening {name}"));
            logged_ready = true;
        }

        // 每条连接单独一个线程：Hub 会同时开多条（api + 通知 + 重连）
        let thread_name = name.clone();
        let raw = handle.0 as isize;
        thread::spawn(move || {
            let h = HANDLE(raw as *mut core::ffi::c_void);
            serve_connection(h, &thread_name, notify_only);
            unsafe {
                let _ = FlushFileBuffers(h);
                let _ = DisconnectNamedPipe(h);
                let _ = CloseHandle(h);
            }
        });
    }
}

#[cfg(windows)]
fn serve_connection(handle: HANDLE, pipe_name: &str, notify_only: bool) {
    log(format!("[{pipe_name}] connected"));
    let mut buf: Vec<u8> = Vec::with_capacity(8192);
    let mut chunk = [0u8; 8192];

    loop {
        let mut read = 0u32;
        let ok = unsafe { ReadFile(handle, Some(&mut chunk), Some(&mut read), None) };
        if ok.is_err() || read == 0 {
            log(format!("[{pipe_name}] disconnected"));
            return;
        }
        buf.extend_from_slice(&chunk[..read as usize]);

        for payload in process_frames(&mut buf, pipe_name, notify_only) {
            let mut written = 0u32;
            let wrote = unsafe {
                WriteFile(handle, Some(payload.as_slice()), Some(&mut written), None)
            };
            if let Err(e) = wrote {
                log(format!("[{pipe_name}] write error: {e}"));
                return;
            }
        }
    }
}

/// 按可执行文件名精确杀进程（大小写不敏感），返回杀掉的个数。
///
/// 给 GUI 侧和看门狗用：清掉真 licensing client、残留的旧进程等。
#[cfg(windows)]
pub fn kill_processes_by_name(name: &str) -> usize {
    let mut killed = 0usize;
    let me = std::process::id();
    unsafe {
        let snap = match CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) {
            Ok(h) => h,
            Err(_) => return 0,
        };
        let mut entry = PROCESSENTRY32W::default();
        entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        if Process32FirstW(snap, &mut entry).is_ok() {
            loop {
                let end = entry
                    .szExeFile
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(entry.szExeFile.len());
                let exe = String::from_utf16_lossy(&entry.szExeFile[..end]);
                if exe.eq_ignore_ascii_case(name) && entry.th32ProcessID != me {
                    if let Ok(proc) = OpenProcess(PROCESS_TERMINATE, false, entry.th32ProcessID) {
                        if TerminateProcess(proc, 1).is_ok() {
                            killed += 1;
                        }
                        let _ = CloseHandle(proc);
                    }
                }
                if Process32NextW(snap, &mut entry).is_err() {
                    break;
                }
            }
        }
        let _ = CloseHandle(snap);
    }
    killed
}

/// 杀掉 WindowsApps 里跑着的真 licensing client（它占住管道会让 Hub 拿到 NotEntitled）
#[cfg(windows)]
fn kill_real_clients(seen: &mut HashSet<u32>) -> usize {
    let mut killed = 0usize;
    let me = std::process::id();
    unsafe {
        let snap = match CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) {
            Ok(h) => h,
            Err(_) => return 0,
        };
        let mut entry = PROCESSENTRY32W::default();
        entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        if Process32FirstW(snap, &mut entry).is_ok() {
            loop {
                let end = entry
                    .szExeFile
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(entry.szExeFile.len());
                let exe = String::from_utf16_lossy(&entry.szExeFile[..end]);
                if exe.eq_ignore_ascii_case(REAL_CLIENT_EXE) && entry.th32ProcessID != me {
                    let pid = entry.th32ProcessID;
                    if !seen.contains(&pid) {
                        if let Ok(proc) = OpenProcess(PROCESS_TERMINATE, false, pid) {
                            if TerminateProcess(proc, 1).is_ok() {
                                log(format!("killed real client pid={pid}"));
                                killed += 1;
                                seen.insert(pid);
                            }
                            let _ = CloseHandle(proc);
                        }
                    }
                }
                if Process32NextW(snap, &mut entry).is_err() {
                    break;
                }
            }
        }
        let _ = CloseHandle(snap);
    }
    if seen.len() > 300 {
        seen.clear();
    }
    killed
}

/// 独占打开锁文件：抢不到说明已有实例在跑
#[cfg(windows)]
fn acquire_single_instance() -> HANDLE {
    let path = state_dir().join("service.lock");
    if let Some(dir) = path.parent() {
        let _ = fs::create_dir_all(dir);
    }
    let wide = to_wide(path.as_os_str());
    unsafe {
        match CreateFileW(
            PCWSTR(wide.as_ptr()),
            FILE_GENERIC_READ.0 | FILE_GENERIC_WRITE.0,
            FILE_SHARE_NONE,
            None,
            OPEN_ALWAYS,
            FILE_ATTRIBUTE_NORMAL,
            None,
        ) {
            Ok(h) => h,
            Err(_) => {
                log("another instance is running, exiting");
                std::process::exit(0);
            }
        }
    }
}

/// 诊断入口：`unifree.exe --probe`
#[cfg(windows)]
pub fn probe() -> ! {
    use windows::Win32::Storage::FileSystem::{
        CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_GENERIC_READ, FILE_GENERIC_WRITE, OPEN_EXISTING,
    };

    let user = user_name();
    log("=== pipe probe start ===");
    for notify in [false, true] {
        for suffix in VERSION_SUFFIXES {
            let name = if notify {
                format!("Unity-LicenseClient-{user}-notifications{suffix}")
            } else {
                format!("Unity-LicenseClient-{user}{suffix}")
            };
            let path = format!(r"\\.\pipe\{name}");
            let wide = to_wide(OsStr::new(&path));
            let res = unsafe {
                CreateFileW(
                    PCWSTR(wide.as_ptr()),
                    (FILE_GENERIC_READ | FILE_GENERIC_WRITE).0,
                    FILE_SHARE_NONE,
                    None,
                    OPEN_EXISTING,
                    FILE_ATTRIBUTE_NORMAL,
                    None,
                )
            };
            match res {
                Ok(handle) => {
                    log(format!("probe {name} => OK"));
                    unsafe {
                        let _ = CloseHandle(handle);
                    }
                }
                Err(e) => {
                    let code = e.code().0 as u32;
                    log(format!("probe {name} => FAIL code={code} ({})", e.message()));
                }
            }
        }
    }
    log("=== pipe probe done ===");
    std::process::exit(0);
}

/// 服务主入口：`unifree.exe --service`
#[cfg(windows)]
pub fn run() -> ! {
    let _lock = acquire_single_instance();
    let _ = fs::create_dir_all(state_dir());
    let _ = fs::write(
        state_dir().join("service.pid"),
        std::process::id().to_string(),
    );
    log(format!(
        "=== fake service started (pid={}) ===",
        std::process::id()
    ));

    let base = format!("Unity-LicenseClient-{}", user_name());
    for suffix in VERSION_SUFFIXES {
        let name = format!("{base}{suffix}");
        thread::spawn(move || pipe_server(name, false));
    }
    for suffix in VERSION_SUFFIXES {
        let name = format!("{base}-notifications{suffix}");
        thread::spawn(move || pipe_server(name, true));
    }

    // 给管道一点起步时间，再开始清场
    thread::sleep(Duration::from_millis(400));
    let stop_file = state_dir().join("fake-guard.stop");
    let mut seen: HashSet<u32> = HashSet::new();

    loop {
        if stop_file.exists() {
            let _ = fs::remove_file(&stop_file);
            log("stop signal received, exiting");
            std::process::exit(0);
        }
        kill_real_clients(&mut seen);
        thread::sleep(Duration::from_secs(5));
    }
}

// ===========================================================================
// macOS 后端：Unix Domain Socket + libproc + flock 单实例锁 + inode 防抢占自愈
// ===========================================================================

#[cfg(target_os = "macos")]
mod macos {
    use super::*;
    use std::io::{Read, Write};
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::path::Path;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::sync::Arc;

    const PROC_PIDPATHINFO_MAXSIZE: usize = 4096;

    static STOP_REQUESTED: AtomicBool = AtomicBool::new(false);

    unsafe extern "C" {
        fn proc_listallpids(buffer: *mut core::ffi::c_void, buffersize: libc::c_int) -> libc::c_int;
        fn proc_pidpath(pid: libc::c_int, buffer: *mut core::ffi::c_void, buffersize: u32) -> libc::c_int;
    }

    extern "C" fn handle_stop_signal(_sig: libc::c_int) {
        STOP_REQUESTED.store(true, Ordering::SeqCst);
    }

    fn install_signal_handlers() {
        unsafe {
            // 对端断开时写 socket 绝不能触发 SIGPIPE 杀掉常驻服务
            libc::signal(libc::SIGPIPE, libc::SIG_IGN);
            libc::signal(libc::SIGTERM, handle_stop_signal as *const () as libc::sighandler_t);
            libc::signal(libc::SIGINT, handle_stop_signal as *const () as libc::sighandler_t);
        }
    }

    fn list_all_pids() -> Vec<libc::pid_t> {
        let count = unsafe { proc_listallpids(std::ptr::null_mut(), 0) };
        if count <= 0 {
            return Vec::new();
        }
        let mut buf = vec![0i32; (count as usize).saturating_add(64)];
        let byte_len = (buf.len() * std::mem::size_of::<i32>()) as libc::c_int;
        let filled = unsafe { proc_listallpids(buf.as_mut_ptr().cast(), byte_len) };
        if filled <= 0 {
            return Vec::new();
        }
        buf.truncate((filled as usize).min(buf.len()));
        buf.into_iter().filter(|&p| p > 0).collect()
    }

    fn pid_exe_name(pid: libc::pid_t) -> Option<String> {
        let mut path_buf = [0u8; PROC_PIDPATHINFO_MAXSIZE];
        let len = unsafe {
            proc_pidpath(pid, path_buf.as_mut_ptr().cast(), path_buf.len() as u32)
        };
        if len <= 0 {
            return None;
        }
        let path_str = String::from_utf8_lossy(&path_buf[..len as usize]);
        Path::new(path_str.as_ref())
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
    }

    pub fn process_exists_by_name(name: &str) -> bool {
        let me = std::process::id() as libc::pid_t;
        for pid in list_all_pids() {
            if pid == me {
                continue;
            }
            if let Some(exe) = pid_exe_name(pid) {
                if exe.eq_ignore_ascii_case(name) {
                    return true;
                }
            }
        }
        false
    }

    pub fn kill_processes_by_name_sig(name: &str, signal: libc::c_int) -> usize {
        let mut killed = 0usize;
        let me = std::process::id() as libc::pid_t;
        for pid in list_all_pids() {
            if pid == me {
                continue;
            }
            if let Some(exe) = pid_exe_name(pid) {
                if exe.eq_ignore_ascii_case(name) {
                    if unsafe { libc::kill(pid, signal) } == 0 {
                        killed += 1;
                    }
                }
            }
        }
        killed
    }

    fn kill_real_clients(seen: &mut HashSet<u32>) -> usize {
        let mut killed = 0usize;
        let me = std::process::id() as libc::pid_t;
        for pid in list_all_pids() {
            if pid == me {
                continue;
            }
            let Some(exe) = pid_exe_name(pid) else {
                continue;
            };
            if REAL_CLIENT_NAMES.iter().any(|n| exe.eq_ignore_ascii_case(n)) {
                let pid_u32 = pid as u32;
                if !seen.contains(&pid_u32) {
                    if unsafe { libc::kill(pid, libc::SIGKILL) } == 0 {
                        log(format!("killed real client {exe} pid={pid}"));
                        killed += 1;
                        seen.insert(pid_u32);
                    }
                }
            }
        }
        if seen.len() > 300 {
            seen.clear();
        }
        killed
    }

    /// 需要监听的所有 Unix Domain Socket 端点（api + notifications）
    fn endpoints(user: &str) -> Vec<(String, PathBuf, bool)> {
        let base = format!("Unity-LicenseClient-{user}");
        let mut out = Vec::new();
        for suffix in VERSION_SUFFIXES {
            let api_name = format!("{base}{suffix}");
            out.push((
                api_name.clone(),
                PathBuf::from(format!("/tmp/{api_name}.sock")),
                false,
            ));

            // 裸名通知通道 + 与 Windows 一致的 -notifications<suffix>
            let notify_a = format!("{base}-notifications{suffix}");
            out.push((
                notify_a.clone(),
                PathBuf::from(format!("/tmp/{notify_a}.sock")),
                true,
            ));

            // Unity.Licensing.Client 对带版本后缀的通道名可能会把 -notifications 拼在末尾
            if !suffix.is_empty() {
                let notify_b = format!("{base}{suffix}-notifications");
                out.push((
                    notify_b.clone(),
                    PathBuf::from(format!("/tmp/{notify_b}.sock")),
                    true,
                ));
            }
        }
        out
    }

    struct ManagedSocket {
        name: String,
        path: PathBuf,
        notify_only: bool,
        ino: Option<u64>,
        generation: Arc<AtomicU64>,
    }

    impl ManagedSocket {
        fn new(name: String, path: PathBuf, notify_only: bool) -> Self {
            Self {
                name,
                path,
                notify_only,
                ino: None,
                generation: Arc::new(AtomicU64::new(0)),
            }
        }

        /// 绑定 socket 并拉起独立 accept 线程；记录 inode 以便检测被真 client 抢占覆盖
        fn bind_and_spawn(&mut self) -> bool {
            let _ = fs::remove_file(&self.path);
            let listener = match UnixListener::bind(&self.path) {
                Ok(l) => l,
                Err(e) => {
                    log(format!("bind socket {} failed: {e}", self.path.display()));
                    return false;
                }
            };
            // 与真 Unity.Licensing.Client 权限一致（srwxr-xr-x）
            let _ = fs::set_permissions(&self.path, fs::Permissions::from_mode(0o755));
            let _ = listener.set_nonblocking(true);

            let ino = fs::metadata(&self.path).map(|m| m.ino()).ok();
            self.ino = ino;
            let my_gen = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
            let gen_ref = Arc::clone(&self.generation);
            let name = self.name.clone();
            let notify_only = self.notify_only;

            log(format!("listening {}", self.path.display()));

            thread::spawn(move || {
                accept_loop(listener, name, notify_only, gen_ref, my_gen);
            });
            true
        }

        /// 若磁盘上的 socket 文件被删或被真 client unlink 后重建（inode 变化），立即重新绑定
        fn ensure_bound(&mut self) {
            let disk_ino = fs::metadata(&self.path).map(|m| m.ino()).ok();
            if disk_ino.is_none() || disk_ino != self.ino {
                log(format!(
                    "socket {} missing or replaced (expected {:?}, got {:?}), rebinding",
                    self.name, self.ino, disk_ino
                ));
                self.bind_and_spawn();
            }
        }

        /// 优雅退出时只清理仍属于本实例的 socket 文件
        fn cleanup(&self) {
            if let Some(expected) = self.ino {
                if let Ok(meta) = fs::metadata(&self.path) {
                    if meta.ino() == expected {
                        let _ = fs::remove_file(&self.path);
                    }
                }
            }
        }
    }

    fn accept_loop(
        listener: UnixListener,
        name: String,
        notify_only: bool,
        generation: Arc<AtomicU64>,
        my_gen: u64,
    ) {
        let fd = listener.as_raw_fd();
        loop {
            if STOP_REQUESTED.load(Ordering::SeqCst)
                || generation.load(Ordering::SeqCst) != my_gen
            {
                return;
            }

            let mut pfd = libc::pollfd {
                fd,
                events: libc::POLLIN,
                revents: 0,
            };
            let ready = unsafe { libc::poll(&mut pfd, 1, 500) };
            if ready <= 0 {
                continue;
            }

            loop {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        let peer_name = name.clone();
                        thread::spawn(move || {
                            serve_unix_connection(stream, &peer_name, notify_only);
                        });
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                    Err(e) => {
                        log(format!("[{name}] accept error: {e}"));
                        thread::sleep(Duration::from_millis(100));
                        break;
                    }
                }
            }
        }
    }

    fn serve_unix_connection(mut stream: UnixStream, sock_name: &str, notify_only: bool) {
        log(format!("[{sock_name}] connected"));
        let mut buf: Vec<u8> = Vec::with_capacity(8192);
        let mut chunk = [0u8; 8192];

        loop {
            match stream.read(&mut chunk) {
                Ok(0) => {
                    log(format!("[{sock_name}] disconnected"));
                    return;
                }
                Ok(n) => {
                    buf.extend_from_slice(&chunk[..n]);
                    for payload in process_frames(&mut buf, sock_name, notify_only) {
                        if let Err(e) = stream.write_all(&payload) {
                            log(format!("[{sock_name}] write error: {e}"));
                            return;
                        }
                        let _ = stream.flush();
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) => {
                    log(format!("[{sock_name}] read error: {e}"));
                    return;
                }
            }
        }
    }

    /// 基于 flock(LOCK_EX | LOCK_NB) 的单实例锁：进程异常崩溃内核也会自动释放
    fn acquire_single_instance() -> fs::File {
        let path = state_dir().join("service.lock");
        if let Some(dir) = path.parent() {
            let _ = fs::create_dir_all(dir);
        }
        let file = match fs::OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .open(&path)
        {
            Ok(f) => f,
            Err(e) => {
                log(format!("open lock file failed: {e}"));
                std::process::exit(1);
            }
        };
        let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
        if rc != 0 {
            log("another instance is running, exiting");
            std::process::exit(0);
        }
        file
    }

    pub fn probe() -> ! {
        let user = user_name();
        log("=== unix socket probe start ===");
        for (name, path, _notify) in endpoints(&user) {
            match UnixStream::connect(&path) {
                Ok(_stream) => {
                    log(format!("probe {name} ({}) => OK", path.display()));
                }
                Err(e) => {
                    log(format!("probe {name} ({}) => FAIL ({e})", path.display()));
                }
            }
        }
        log("=== unix socket probe done ===");
        std::process::exit(0);
    }

    pub fn run() -> ! {
        install_signal_handlers();
        let _lock = acquire_single_instance();
        let _ = fs::create_dir_all(state_dir());
        let _ = fs::write(
            state_dir().join("service.pid"),
            std::process::id().to_string(),
        );
        log(format!(
            "=== fake service started (macOS, pid={}, user={}) ===",
            std::process::id(),
            user_name()
        ));

        // 启动时先清一次已在跑的真 client，避免它们占着 socket 文件
        let mut seen: HashSet<u32> = HashSet::new();
        let pre_killed = kill_real_clients(&mut seen);
        if pre_killed > 0 {
            thread::sleep(Duration::from_millis(200));
        }

        let user = user_name();
        let mut sockets: Vec<ManagedSocket> = endpoints(&user)
            .into_iter()
            .map(|(name, path, notify)| ManagedSocket::new(name, path, notify))
            .collect();

        for sock in &mut sockets {
            sock.bind_and_spawn();
        }

        let stop_file = state_dir().join("fake-guard.stop");

        loop {
            if STOP_REQUESTED.load(Ordering::SeqCst) || stop_file.exists() {
                break;
            }

            let killed = kill_real_clients(&mut seen);
            if killed > 0 {
                thread::sleep(Duration::from_millis(100));
            }

            for sock in &mut sockets {
                sock.ensure_bound();
            }

            // 每 5 秒扫一次进程，每 500ms 响应一次停止信号，保证停用无卡顿
            for _ in 0..10 {
                if STOP_REQUESTED.load(Ordering::SeqCst) || stop_file.exists() {
                    break;
                }
                thread::sleep(Duration::from_millis(500));
            }
        }

        STOP_REQUESTED.store(true, Ordering::SeqCst);
        let _ = fs::remove_file(&stop_file);
        for sock in &sockets {
            sock.cleanup();
        }
        let _ = fs::remove_file(state_dir().join("service.pid"));
        log("stop signal received, exiting cleanly");
        std::process::exit(0);
    }
}

#[cfg(target_os = "macos")]
pub fn process_exists_by_name(name: &str) -> bool {
    macos::process_exists_by_name(name)
}

#[cfg(target_os = "macos")]
pub fn kill_processes_by_name(name: &str) -> usize {
    macos::kill_processes_by_name_sig(name, libc::SIGTERM)
}

#[cfg(target_os = "macos")]
pub fn kill_processes_by_name_force(name: &str) -> usize {
    macos::kill_processes_by_name_sig(name, libc::SIGKILL)
}

#[cfg(target_os = "macos")]
pub fn probe() -> ! {
    macos::probe()
}

#[cfg(target_os = "macos")]
pub fn run() -> ! {
    macos::run()
}

#[cfg(all(not(windows), not(target_os = "macos")))]
pub fn kill_processes_by_name(_name: &str) -> usize {
    0
}

#[cfg(test)]
mod tests {
    use super::*;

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
                "com.unity.editor.access.xlts"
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
        assert!(!ids.contains(&"com.unity.editor.access.xlts"));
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
            "F4-I0SA-6VDD-WI39-41QP-XXXX"
        );
        assert!(parsed["entitlements"]
            .get("com.unity.editor.platforms.nintendo3ds")
            .is_none());
        assert_eq!(parsed["serialNumber"], "F4-I0SA-6VDD-WI39-41QP-XXXX");
        assert_eq!(buf, br#"{"messageType":"partial"#);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_helpers_parse_versions_and_ioreg() {
        assert_eq!(macos_os_numeric("15.3.1"), "150301");
        assert_eq!(macos_os_numeric("27.2.1"), "270201");
        let sample = r#"
          "IOPlatformUUID" = "2ED7246B-87C7-5720-B7F3-D19568D5A3B7"
          "IOPlatformSerialNumber" = "YV42P2KFF7"
        "#;
        assert_eq!(
            parse_ioreg_string(sample, "IOPlatformUUID").as_deref(),
            Some("2ED7246B-87C7-5720-B7F3-D19568D5A3B7")
        );
        assert_eq!(
            parse_ioreg_string(sample, "IOPlatformSerialNumber").as_deref(),
            Some("YV42P2KFF7")
        );
    }
}
