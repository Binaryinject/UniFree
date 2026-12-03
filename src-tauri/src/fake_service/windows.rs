//! Windows 后端：Named Pipe + ToolHelp32 + FILE_SHARE_NONE 单实例锁。

use std::collections::HashSet;
use std::ffi::OsStr;
use std::fs;
use std::os::windows::ffi::OsStrExt;
use std::thread;
use std::time::Duration;

use serde_json::{json, Value};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{CloseHandle, GetLastError, ERROR_PIPE_CONNECTED, HANDLE};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FlushFileBuffers, ReadFile, WriteFile, FILE_ATTRIBUTE_NORMAL, FILE_GENERIC_READ,
    FILE_GENERIC_WRITE, FILE_SHARE_NONE, OPEN_ALWAYS, OPEN_EXISTING, PIPE_ACCESS_DUPLEX,
};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_BYTE, PIPE_TYPE_BYTE,
    PIPE_UNLIMITED_INSTANCES, PIPE_WAIT,
};
use windows::Win32::System::Threading::{OpenProcess, TerminateProcess, PROCESS_TERMINATE};

use super::{log, process_frames, state_dir, user_name, VERSION_SUFFIXES};

/// Windows 真 licensing client 的进程名（WindowsApps 里那个）
const REAL_CLIENT_EXE: &str = "Unity.Licensing.Client.exe";

fn to_wide(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain(std::iter::once(0)).collect()
}

fn computer_name() -> String {
    std::env::var("COMPUTERNAME").unwrap_or_else(|_| "DESKTOP".to_string())
}

pub(super) fn handshake_context() -> Value {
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

/// 枚举所有非自身进程（可执行文件名 + PID）
fn for_each_process(mut f: impl FnMut(&str, u32)) {
    let me = std::process::id();
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return;
        };
        let mut entry = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        if Process32FirstW(snap, &mut entry).is_ok() {
            loop {
                if entry.th32ProcessID != me {
                    let end = entry
                        .szExeFile
                        .iter()
                        .position(|&c| c == 0)
                        .unwrap_or(entry.szExeFile.len());
                    let exe = String::from_utf16_lossy(&entry.szExeFile[..end]);
                    f(&exe, entry.th32ProcessID);
                }
                if Process32NextW(snap, &mut entry).is_err() {
                    break;
                }
            }
        }
        let _ = CloseHandle(snap);
    }
}

fn terminate_pid(pid: u32) -> bool {
    unsafe {
        let Ok(proc) = OpenProcess(PROCESS_TERMINATE, false, pid) else {
            return false;
        };
        let ok = TerminateProcess(proc, 1).is_ok();
        let _ = CloseHandle(proc);
        ok
    }
}

/// 按可执行文件名精确杀进程（大小写不敏感），返回杀掉的个数。
pub fn kill_processes_by_name(name: &str) -> usize {
    let mut killed = 0usize;
    for_each_process(|exe, pid| {
        if exe.eq_ignore_ascii_case(name) && terminate_pid(pid) {
            killed += 1;
        }
    });
    killed
}

/// 杀掉 WindowsApps 里跑着的真 licensing client（它占住管道会让 Hub 拿到 NotEntitled）
fn kill_real_clients(seen: &mut HashSet<u32>) -> usize {
    let mut killed = 0usize;
    for_each_process(|exe, pid| {
        if exe.eq_ignore_ascii_case(REAL_CLIENT_EXE) && !seen.contains(&pid) && terminate_pid(pid) {
            log(format!("killed real client pid={pid}"));
            killed += 1;
            seen.insert(pid);
        }
    });
    if seen.len() > 300 {
        seen.clear();
    }
    killed
}

fn pipe_server(name: String, notify_only: bool) {
    let full = format!(r"\\.\pipe\{name}");
    let wide = to_wide(OsStr::new(&full));
    let mut logged_ready = false;

    loop {
        // 与 Unity 真 client 一致：不传安全描述符，用系统默认 DACL（asInvoker 进程下
        // 不会出现 High 完整性级别挡住普通权限 Hub 的问题）。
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
pub fn probe() -> ! {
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
