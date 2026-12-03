//! 扫描已安装的 Unity Hub 与 Unity Editor 路径（供许可服务配置与旧版补丁还原使用）。

use serde::Deserialize;
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

pub struct ScannedEditor {
    pub version: String,
    pub path: String,
    pub dll_path: String,
}

fn base_install_path() -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        let pf = std::env::var("PROGRAMFILES").unwrap_or_else(|_| r"C:\Program Files".into());
        PathBuf::from(pf).join("Unity").join("Hub").join("Editor")
    }
    #[cfg(target_os = "macos")]
    {
        PathBuf::from("/Applications/Unity/Hub/Editor")
    }
    #[cfg(target_os = "linux")]
    {
        let home = std::env::var("HOME").unwrap_or_else(|_| "/home".into());
        PathBuf::from(home).join("Unity").join("Hub").join("Editor")
    }
}

pub fn hub_app_data() -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        let appdata = std::env::var("APPDATA").unwrap_or_else(|_| {
            let home = std::env::var("USERPROFILE").unwrap_or_else(|_| r"C:\Users\Public".into());
            PathBuf::from(home)
                .join("AppData")
                .join("Roaming")
                .to_string_lossy()
                .to_string()
        });
        PathBuf::from(appdata).join("UnityHub")
    }
    #[cfg(target_os = "macos")]
    {
        let home = std::env::var("HOME").unwrap_or_else(|_| "/home".into());
        PathBuf::from(home)
            .join("Library")
            .join("Application Support")
            .join("UnityHub")
    }
    #[cfg(target_os = "linux")]
    {
        let xdg = std::env::var("XDG_DATA_HOME").ok().map(PathBuf::from);
        let home = std::env::var("HOME").unwrap_or_else(|_| "/home".into());
        xdg.unwrap_or_else(|| PathBuf::from(home).join(".local").join("share"))
            .join("unityhub")
    }
}

fn editor_exe_for_folder(folder: &Path) -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        folder.join("Editor").join("Unity.exe")
    }
    #[cfg(target_os = "macos")]
    {
        folder.join("Unity.app")
    }
    #[cfg(target_os = "linux")]
    {
        folder.join("Editor").join("Unity")
    }
}

fn is_native_aot_editor(version: &str) -> bool {
    let normalized = version
        .split(|c: char| !c.is_ascii_digit() && c != '.')
        .find(|token| {
            !token.is_empty() && token.chars().next().is_some_and(|c| c.is_ascii_digit())
        })
        .unwrap_or(version);
    let parts: Vec<&str> = normalized.split('.').collect();
    if parts.len() < 2 {
        return false;
    }
    let major: u32 = parts[0].parse().unwrap_or(0);
    let minor: u32 = parts[1].parse().unwrap_or(0);
    major == 6000 && minor >= 7
}

fn target_file_name_for_version(version_folder: &str) -> &'static str {
    let normalized = version_folder
        .split(|c: char| !c.is_ascii_digit() && c != '.')
        .find(|token| {
            !token.is_empty() && token.chars().next().is_some_and(|c| c.is_ascii_digit())
        })
        .unwrap_or(version_folder);
    if is_native_aot_editor(normalized) {
        #[cfg(target_os = "windows")]
        {
            "Unity.Licensing.Client.exe"
        }
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        {
            "Unity.Licensing.Client"
        }
    } else if normalized.starts_with('6') {
        "Unity.Licensing.EntitlementResolver.dll"
    } else {
        "System.Security.Cryptography.Xml.dll"
    }
}

/// 编辑器自带 licensing client 所在目录（跨平台统一入口）
pub fn editor_licensing_dir(folder: &Path) -> PathBuf {
    #[cfg(target_os = "macos")]
    {
        let helpers = folder
            .join("Unity.app")
            .join("Contents")
            .join("Helpers")
            .join("UnityLicensingClient.app")
            .join("Contents")
            .join("MacOS");
        if helpers.exists() {
            return helpers;
        }
        folder
            .join("Unity.app")
            .join("Contents")
            .join("Resources")
            .join("Licensing")
            .join("Client")
    }
    #[cfg(not(target_os = "macos"))]
    {
        folder
            .join("Editor")
            .join("Data")
            .join("Resources")
            .join("Licensing")
            .join("Client")
    }
}

fn dll_path_for_folder(folder: &Path) -> PathBuf {
    let version = folder.file_name().unwrap_or_default().to_string_lossy();
    let target_name = target_file_name_for_version(&version);
    let client = editor_licensing_dir(folder);
    let preferred = client.join(target_name);
    if preferred.exists() {
        preferred
    } else if client.join("Unity.Licensing.Client.exe").exists() {
        client.join("Unity.Licensing.Client.exe")
    } else if client.join("Unity.Licensing.Client").exists() {
        client.join("Unity.Licensing.Client")
    } else if client.join("Unity.Licensing.EntitlementResolver.dll").exists() {
        client.join("Unity.Licensing.EntitlementResolver.dll")
    } else {
        client.join("System.Security.Cryptography.Xml.dll")
    }
}

fn clean_version(raw: &str) -> String {
    raw.split('_').next().unwrap_or(raw).trim().to_string()
}

#[cfg(target_os = "windows")]
fn read_unity_exe_version(exe: &Path) -> Option<String> {
    use std::os::windows::ffi::OsStrExt;
    use windows::core::PCWSTR;
    use windows::Win32::Storage::FileSystem::{
        GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW,
    };

    let wide: Vec<u16> = exe.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
    unsafe {
        let size = GetFileVersionInfoSizeW(PCWSTR(wide.as_ptr()), None);
        if size == 0 {
            return None;
        }
        let mut buf = vec![0u8; size as usize];
        if GetFileVersionInfoW(PCWSTR(wide.as_ptr()), 0, size, buf.as_mut_ptr() as *mut _).is_err() {
            return None;
        }
        let make_key = |s: &str| -> Vec<u16> { s.encode_utf16().chain(std::iter::once(0)).collect() };
        let trans_key = make_key("\\VarFileInfo\\Translation");
        let mut trans_ptr: *mut std::ffi::c_void = std::ptr::null_mut();
        let mut trans_len = 0u32;
        if !VerQueryValueW(
            buf.as_ptr() as *const _,
            PCWSTR(trans_key.as_ptr()),
            &mut trans_ptr,
            &mut trans_len,
        )
        .as_bool()
            || trans_ptr.is_null()
            || trans_len < 4
        {
            return None;
        }
        let lang = *(trans_ptr as *const u16);
        let codepage = *((trans_ptr as *const u16).add(1));
        let product_key =
            make_key(&format!("\\StringFileInfo\\{lang:04x}{codepage:04x}\\ProductVersion"));
        let mut val_ptr: *mut std::ffi::c_void = std::ptr::null_mut();
        let mut val_len = 0u32;
        if !VerQueryValueW(
            buf.as_ptr() as *const _,
            PCWSTR(product_key.as_ptr()),
            &mut val_ptr,
            &mut val_len,
        )
        .as_bool()
            || val_ptr.is_null()
            || val_len == 0
        {
            return None;
        }
        let chars = std::slice::from_raw_parts(
            val_ptr as *const u16,
            (val_len as usize).saturating_sub(1),
        );
        let version = String::from_utf16_lossy(chars);
        (!version.is_empty()).then(|| clean_version(&version))
    }
}

#[cfg(target_os = "macos")]
fn read_unity_exe_version(app: &Path) -> Option<String> {
    if let Some(name) = app.parent().and_then(|p| p.file_name()) {
        let version = name.to_string_lossy().to_string();
        if version.chars().next().is_some_and(|c| c.is_ascii_digit()) {
            return Some(version);
        }
    }
    let plist = app.join("Contents").join("Info.plist");
    let out = std::process::Command::new("/usr/libexec/PlistBuddy")
        .args(["-c", "Print :CFBundleVersion"])
        .arg(&plist)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let version = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (!version.is_empty()).then(|| clean_version(&version))
}

#[cfg(target_os = "linux")]
fn read_unity_exe_version(exe: &Path) -> Option<String> {
    exe.parent()
        .and_then(|p| p.parent())
        .and_then(|p| p.file_name())
        .map(|n| clean_version(&n.to_string_lossy()))
}

fn scan_folder(base: &Path) -> Vec<ScannedEditor> {
    let mut editors = Vec::new();
    let Ok(entries) = fs::read_dir(base) else {
        return editors;
    };
    for entry in entries.flatten() {
        let folder = entry.path();
        let exe = editor_exe_for_folder(&folder);
        if !exe.exists() {
            continue;
        }
        let Some(version) = read_unity_exe_version(&exe) else {
            continue;
        };
        let dll = dll_path_for_folder(&folder);
        editors.push(ScannedEditor {
            version,
            path: exe.to_string_lossy().to_string(),
            dll_path: dll.to_string_lossy().to_string(),
        });
    }
    editors
}

#[derive(Deserialize)]
struct LocatedEditorData {
    data: Option<Vec<LocatedEditor>>,
}

#[derive(Deserialize)]
struct LocatedEditor {
    version: Option<String>,
    location: Option<serde_json::Value>,
}

fn read_located_editors() -> Vec<ScannedEditor> {
    let mut editors = Vec::new();
    let app_data = hub_app_data();

    for key in ["editors-v2.json", "editors.json"] {
        let path = app_data.join(key);
        let Ok(content) = fs::read_to_string(&path) else {
            continue;
        };

        if key == "editors-v2.json" {
            if let Ok(parsed) = serde_json::from_str::<LocatedEditorData>(&content) {
                for e in parsed.data.unwrap_or_default() {
                    if let Some(info) = build_editor_info(
                        e.version.as_deref().unwrap_or(""),
                        e.location.as_ref(),
                    ) {
                        if !editors
                            .iter()
                            .any(|existing: &ScannedEditor| existing.dll_path == info.dll_path)
                        {
                            editors.push(info);
                        }
                    }
                }
            }
        } else if let Ok(map) = serde_json::from_str::<serde_json::Value>(&content) {
            if let Some(obj) = map.as_object() {
                for val in obj.values() {
                    let version = val.get("version").and_then(|v| v.as_str()).unwrap_or("");
                    if let Some(info) = build_editor_info(version, val.get("location")) {
                        if !editors
                            .iter()
                            .any(|e: &ScannedEditor| e.dll_path == info.dll_path)
                        {
                            editors.push(info);
                        }
                    }
                }
            }
        }
        if !editors.is_empty() {
            break;
        }
    }
    editors
}

fn build_editor_info(version: &str, location: Option<&serde_json::Value>) -> Option<ScannedEditor> {
    if version.is_empty() {
        return None;
    }
    let exe_path = match location {
        Some(serde_json::Value::String(s)) => PathBuf::from(s),
        Some(serde_json::Value::Array(arr)) => PathBuf::from(arr.first()?.as_str()?),
        _ => return None,
    };
    if !exe_path.exists() {
        return None;
    }
    let dll = derive_dll_from_exe(&exe_path);
    Some(ScannedEditor {
        version: version.to_string(),
        path: exe_path.to_string_lossy().to_string(),
        dll_path: dll.to_string_lossy().to_string(),
    })
}

fn derive_dll_from_exe(exe: &Path) -> PathBuf {
    let Some(parent) = exe.parent() else {
        return PathBuf::new();
    };
    #[cfg(target_os = "macos")]
    let folder = parent.to_path_buf();
    #[cfg(not(target_os = "macos"))]
    let folder = if parent.file_name().map(|n| n == "Editor").unwrap_or(false) {
        parent
            .parent()
            .map(|p| p.to_path_buf())
            .unwrap_or_else(|| parent.to_path_buf())
    } else {
        parent.to_path_buf()
    };
    if !folder.exists() {
        return PathBuf::new();
    }
    dll_path_for_folder(&folder)
}

fn read_secondary_install_path() -> Option<PathBuf> {
    let content = fs::read_to_string(hub_app_data().join("secondaryInstallPath.json")).ok()?;
    let json: serde_json::Value = serde_json::from_str(&content).ok()?;
    let p = PathBuf::from(json.as_str()?);
    p.exists().then_some(p)
}

/// Unity Hub 安装位置：macOS 为 `.app` 包目录，Windows 为含 `Unity Hub.exe` 的目录。
pub fn hub_install_dir() -> PathBuf {
    if let Some(custom_path) = crate::app_config::get_hub_install_path() {
        return normalize_hub_install_dir(custom_path);
    }
    #[cfg(target_os = "windows")]
    {
        let pf = std::env::var("PROGRAMFILES").unwrap_or_else(|_| r"C:\Program Files".into());
        PathBuf::from(pf).join("Unity Hub")
    }
    #[cfg(target_os = "macos")]
    {
        PathBuf::from("/Applications/Unity Hub.app")
    }
    #[cfg(target_os = "linux")]
    {
        PathBuf::from("/usr/share/unityhub")
    }
}

fn normalize_hub_install_dir(path: PathBuf) -> PathBuf {
    #[cfg(target_os = "macos")]
    {
        if path.extension().map(|e| e == "app").unwrap_or(false) {
            return path;
        }
        let app = path.join("Unity Hub.app");
        if app.exists() {
            return app;
        }
    }
    path
}

pub fn hub_resources_path() -> PathBuf {
    #[cfg(target_os = "macos")]
    {
        hub_install_dir().join("Contents").join("Resources")
    }
    #[cfg(not(target_os = "macos"))]
    {
        hub_install_dir().join("resources")
    }
}

pub fn hub_licensing_dir() -> PathBuf {
    #[cfg(target_os = "macos")]
    {
        hub_install_dir()
            .join("Contents")
            .join("Frameworks")
            .join("UnityLicensingClient_V1.app")
            .join("Contents")
            .join("MacOS")
    }
    #[cfg(not(target_os = "macos"))]
    {
        hub_install_dir().join("UnityLicensingClient_V1")
    }
}

fn dedup_extend(
    editors: Vec<ScannedEditor>,
    all: &mut Vec<ScannedEditor>,
    seen: &mut HashSet<String>,
) {
    for e in editors {
        if seen.insert(e.dll_path.clone()) {
            all.push(e);
        }
    }
}

pub fn scan_installed_editors() -> Vec<ScannedEditor> {
    let mut all = Vec::new();
    let mut seen = HashSet::new();

    dedup_extend(scan_folder(&base_install_path()), &mut all, &mut seen);
    if let Some(secondary) = read_secondary_install_path() {
        dedup_extend(scan_folder(&secondary), &mut all, &mut seen);
    }
    dedup_extend(read_located_editors(), &mut all, &mut seen);

    for custom_path in crate::app_config::get_editor_scan_paths() {
        let path = PathBuf::from(&custom_path);
        if !path.exists() {
            continue;
        }
        let exe = editor_exe_for_folder(&path);
        if exe.exists() {
            if let Some(version) = read_unity_exe_version(&exe) {
                let dll = dll_path_for_folder(&path);
                dedup_extend(
                    vec![ScannedEditor {
                        version,
                        path: exe.to_string_lossy().to_string(),
                        dll_path: dll.to_string_lossy().to_string(),
                    }],
                    &mut all,
                    &mut seen,
                );
            }
        }
        dedup_extend(scan_folder(&path), &mut all, &mut seen);
    }

    all
}
