//! 本地许可服务（Rust 实现，替代 PowerShell + Node 版本）
//!
//! 在 `\\.\pipe\Unity-LicenseClient-<user>` 上冒充 Unity 自带的 licensing client，
//! 对 Hub / 编辑器的授权查询直接回「已授权」。不修改任何 Unity 文件，不需要 ULF。
//!
//! 协议（抓包实测）：明文 JSON，帧分隔符是 `0x0C`（Form Feed），**不是** `\n`。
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
use std::ffi::OsStr;
use std::fs;
use std::os::windows::ffi::OsStrExt;
use std::path::PathBuf;
use std::thread;
use std::time::Duration;

use serde_json::{json, Map, Value};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{CloseHandle, GetLastError, ERROR_PIPE_CONNECTED, HANDLE};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FlushFileBuffers, ReadFile, WriteFile, FILE_ATTRIBUTE_NORMAL, FILE_GENERIC_READ,
    FILE_GENERIC_WRITE, FILE_SHARE_NONE, OPEN_ALWAYS, PIPE_ACCESS_DUPLEX,
};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_BYTE, PIPE_TYPE_BYTE,
    PIPE_UNLIMITED_INSTANCES, PIPE_WAIT,
};
use windows::Win32::System::Threading::{OpenProcess, TerminateProcess, PROCESS_TERMINATE};

/// 帧分隔符：0x0C。Hub 与真 client 双方都用它收尾。
const FRAME_SEP: u8 = 0x0C;

/// 真 licensing client 的进程名（WindowsApps 里那个）
const REAL_CLIENT_EXE: &str = "Unity.Licensing.Client.exe";

/// 管道名后缀：Hub 先试带协议版本的名字，再退回裸名。
/// 4.x 用 1.19，3.x 用 1.17/1.18，编辑器 2020-6000 各不同 —— 全部占上。
const VERSION_SUFFIXES: [&str; 6] = ["", "-1.19.0", "-1.18.0", "-1.18", "-1.17.4", "-1.17"];

fn to_wide(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain(std::iter::once(0)).collect()
}

// 管道的安全描述符：与 Unity 真 client 一致，交给系统默认 DACL
// （创建者 + SYSTEM + Administrators）。
// 关键前提是服务进程以 asInvoker 运行 —— 提权进程的 High 完整性级别会让
// 普通权限的 Hub 连不上，那种情况下即使显式写 DACL 也没用。
// 曾经尝试过的写法（保留说明，勿轻易重试）：
//   D:P(A;;GA;;;WD)(A;;GA;;;SY)(A;;GA;;;BA)(A;;GA;;;IU)  -> 默认 DACL 已够用
//   …S:(ML;;NW;;;ME)                                      -> 非提权进程无 SeSecurityPrivilege，整份 SD 会被拒

fn appdata_hub() -> PathBuf {
    let base = std::env::var("APPDATA").unwrap_or_else(|_| ".".to_string());
    PathBuf::from(base).join("UnityHub")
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
    std::env::var("USERNAME").unwrap_or_else(|_| "user".to_string())
}

fn computer_name() -> String {
    std::env::var("COMPUTERNAME").unwrap_or_else(|_| "DESKTOP".to_string())
}

/// 授权组签名。
/// 抓包对照：真 client 的 group 带 `tag`/`type`（空串），Hub 4.x 用 serde 反序列化，
/// 字段缺失会让整条应答被判失败并回落到 404，所以这几个字段一个都不能省。
///
/// `entitlementGroupId` 会原样出现在「关于」对话框的 SERIAL NUMBER 上，所以必须是
/// `F4-XXXX-...` 这种序号格式；曾经填过 Base64（真 EntitlementLicense.xml 里的
/// EntitlementGroup Id），结果 SERIAL NUMBER 变成一长串 Base64，且 LICENSE TYPE 不变。
fn entitlement_group() -> Value {
    json!({
        "productName": "Unity Pro",
        "productType": "Unknown",
        "entitlementGroupId": "F4-I0SA-6VDD-WI39-41QP-XXXX",
        "entitlementGroupIdHash": "23ea41e9f617830b2e7b1b876977c2e7dcba6205",
        "licenseType": "ULF",
        "licenseFilePath": "C:\\ProgramData\\Unity\\Unity_lic.ulf",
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
            let mut seen: std::collections::HashSet<String> = matched
                .iter()
                .filter_map(|v| v.get("entitlementId").and_then(|x| x.as_str()))
                .map(|s| s.to_string())
                .collect();
            for (list, is_pkg) in [(&ids, false), (&pkgs, true)] {
                for e in list {
                    // 编辑器会把 matchedEntitlements 印在 splash 的 LICENSE TYPE 上，
                    // access.* / platforms.* / watermarks.* 只会加噪音（"Not for release"
                    // 之类），Hub 授权判定只认 com.unity.editor.ui，所以这些不回。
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

/// 单根管道的 accept 循环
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
                // 与 Unity 真 client 一致：不传安全描述符，用系统默认 DACL
                // （创建者 + SYSTEM + Administrators）。Hub 和编辑器都以同一个
                // 登录用户运行，默认 DACL 完全够用；本程序以 asInvoker 运行，
                // 也不会出现提权进程 High 完整性级别挡住普通进程的问题。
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

        // 每条连接单独一个线程：Hub 会同时开多条（api + 通知 + 重连），
        // 如果在 accept 循环里直接处理，后续连接就永远接不上，Hub 会判超时
        // 然后反复拉起真 client。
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

/// 单条连接：按 0x0C 切帧，逐帧应答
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

        // 逐帧处理
        while let Some(pos) = buf.iter().position(|&b| b == FRAME_SEP) {
            let frame: Vec<u8> = buf.drain(..=pos).collect();
            let text = String::from_utf8_lossy(&frame[..frame.len() - 1])
                .trim()
                .to_string();
            if text.is_empty() {
                continue;
            }
            if notify_only {
                // 通知管道只保持连接，不回包
                continue;
            }
            match serde_json::from_str::<Value>(&text) {
                Ok(req) => {
                    let res = respond(&req);
                    let mut payload = match serde_json::to_vec(&res) {
                        Ok(p) => p,
                        Err(e) => {
                            log(format!("[{pipe_name}] serialize error: {e}"));
                            continue;
                        }
                    };
                    payload.push(FRAME_SEP);
                    let mut written = 0u32;
                    let wrote = unsafe {
                        WriteFile(handle, Some(payload.as_slice()), Some(&mut written), None)
                    };
                    if let Err(e) = wrote {
                        log(format!("[{pipe_name}] write error: {e}"));
                        return;
                    }
                }
                Err(e) => {
                    log(format!(
                        "[{pipe_name}] unparsable: {e} :: {}",
                        text.chars().take(120).collect::<String>()
                    ));
                }
            }
        }
    }
}

/// 按可执行文件名精确杀进程（大小写不敏感），返回杀掉的个数。
///
/// 给 GUI 侧和看门狗用：清掉真 licensing client、残留的旧进程等。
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
/// 逐个尝试连接自己创建的管道，把确切的 Win32 错误码写进日志，
/// 用来区分「管道不存在」「权限不足」「实例被占满」。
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
