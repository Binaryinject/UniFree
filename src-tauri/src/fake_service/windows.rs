//! Windows 后端：Named Pipe + ToolHelp32 + FILE_SHARE_NONE 单实例锁。

use std::collections::{BTreeSet, HashSet};
use std::ffi::OsStr;
use std::fs;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::thread;
use std::time::Duration;

use serde_json::{json, Value};
use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_PIPE_CONNECTED, HANDLE, HLOCAL, HWND, LocalFree,
};
use windows::Win32::NetworkManagement::NetManagement::{
    FILTER_NORMAL_ACCOUNT, MAX_PREFERRED_LENGTH, NetApiBufferFree, NetUserEnum, USER_INFO_0,
};
use windows::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows::Win32::Security::{
    DuplicateTokenEx, GetTokenInformation, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES,
    SecurityImpersonation, TokenElevation, TokenPrimary, TOKEN_ACCESS_MASK, TOKEN_ADJUST_DEFAULT,
    TOKEN_ADJUST_SESSIONID, TOKEN_ASSIGN_PRIMARY, TOKEN_DUPLICATE, TOKEN_ELEVATION, TOKEN_QUERY,
};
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
use windows::Win32::System::Threading::{
    CreateProcessWithTokenW, GetCurrentProcess, OpenProcess, OpenProcessToken, TerminateProcess,
    CREATE_NO_WINDOW, CREATE_PROCESS_LOGON_FLAGS, PROCESS_INFORMATION,
    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE, STARTF_USESHOWWINDOW, STARTUPINFOW,
};
use windows::Win32::UI::WindowsAndMessaging::{GetShellWindow, GetWindowThreadProcessId, SW_HIDE};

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

unsafe fn pwstr_to_string(p: PWSTR) -> Option<String> {
    if p.is_null() {
        return None;
    }
    let mut len = 0usize;
    unsafe {
        while *p.0.add(len) != 0 && len < 1024 {
            len += 1;
        }
        Some(String::from_utf16_lossy(std::slice::from_raw_parts(p.0, len)))
    }
}

/// 枚举本机所有本地普通用户（排除内置服务/访客等账户）。
/// 编辑器 / Jenkins 等 CI 进程可能跑在别的账户下，需要为这些账户也占住管道。
fn local_users() -> Vec<String> {
    let mut names = Vec::new();
    unsafe {
        let mut buf: *mut u8 = std::ptr::null_mut();
        let mut read = 0u32;
        let mut total = 0u32;
        let status = NetUserEnum(
            PCWSTR::null(),
            0,
            FILTER_NORMAL_ACCOUNT,
            &mut buf,
            MAX_PREFERRED_LENGTH,
            &mut read,
            &mut total,
            None,
        );
        if status == 0 && !buf.is_null() {
            let entries = std::slice::from_raw_parts(buf as *const USER_INFO_0, read as usize);
            for e in entries {
                if let Some(name) = pwstr_to_string(e.usri0_name) {
                    let name = name.trim().to_string();
                    if !name.is_empty() {
                        names.push(name);
                    }
                }
            }
            let _ = NetApiBufferFree(Some(buf as *const core::ffi::c_void));
        }
    }
    names
}

/// 读取 `extra-users.txt`（`#` 开头为注释，每行一个用户名）。
/// 先读服务账户自己的 `%APPDATA%\UnityHub\fake-guard\extra-users.txt`，
/// 再读机器级的 `%ProgramData%\UniFree\extra-users.txt` —— 域账户、账户名与
/// `USERNAME` 不一致等无法自动枚举的情况由它补上。
fn extra_users() -> Vec<String> {
    let mut paths = vec![state_dir().join("extra-users.txt")];
    if let Ok(pd) = std::env::var("ProgramData") {
        if !pd.trim().is_empty() {
            paths.push(Path::new(&pd).join("UniFree").join("extra-users.txt"));
        }
    }
    let mut out = Vec::new();
    for path in paths {
        let Ok(text) = fs::read_to_string(&path) else {
            continue;
        };
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            out.push(line.to_string());
        }
    }
    out
}

/// 服务应当监听的全部用户名：当前用户 + 本机所有本地用户 + extra-users.txt。
pub(super) fn service_usernames() -> Vec<String> {
    let mut set = BTreeSet::new();
    set.insert(user_name());
    for u in local_users() {
        set.insert(u);
    }
    for u in extra_users() {
        set.insert(u);
    }
    set.into_iter().collect()
}

/// 管道安全描述符：允许本机任何账户（Everyone）读写。
/// 服务本身以 asInvoker（Medium 完整性）运行，其他账户的编辑器 / CI 进程
/// 才能连上我们占的 `\\.\pipe\Unity-LicenseClient-<user>`。
fn pipe_security_descriptor() -> Option<PSECURITY_DESCRIPTOR> {
    let sddl: Vec<u16> = "D:(A;;GA;;;WD)\0".encode_utf16().collect();
    let mut sd = PSECURITY_DESCRIPTOR::default();
    unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            PCWSTR(sddl.as_ptr()),
            SDDL_REVISION_1,
            &mut sd,
            None,
        )
        .ok()?;
    }
    Some(sd)
}

fn pipe_server(name: String, notify_only: bool) {
    let full = format!(r"\\.\pipe\{name}");
    let wide = to_wide(OsStr::new(&full));
    let mut logged_ready = false;

    loop {
        // 显式 DACL 允许 Everyone，跨账户（如 CI 的 jenkins 用户）也能连；
        // 服务保持 asInvoker（Medium 完整性），不出现 High IL 挡住普通进程的问题。
        let sd = pipe_security_descriptor();
        let sa = sd.as_ref().map(|d| SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: d.0,
            bInheritHandle: false.into(),
        });
        let handle = unsafe {
            CreateNamedPipeW(
                PCWSTR(wide.as_ptr()),
                PIPE_ACCESS_DUPLEX,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT,
                PIPE_UNLIMITED_INSTANCES,
                65536,
                65536,
                0,
                sa.as_ref().map(|a| a as *const SECURITY_ATTRIBUTES),
            )
        };
        if let Some(d) = sd {
            unsafe {
                let _ = LocalFree(HLOCAL(d.0));
            }
        }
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
    log(format!(
        "users: {}",
        service_usernames().join(", ")
    ));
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

/// 为用户名集合里每个还没有线程的账户启动管道监听线程
fn spawn_user_pipes(spawned: &mut HashSet<String>, users: &[String]) {
    for user in users {
        if !spawned.insert(user.clone()) {
            continue;
        }
        let base = format!("Unity-LicenseClient-{user}");
        for suffix in VERSION_SUFFIXES {
            let name = format!("{base}{suffix}");
            thread::spawn(move || pipe_server(name, false));
        }
        for suffix in VERSION_SUFFIXES {
            let name = format!("{base}-notifications{suffix}");
            thread::spawn(move || pipe_server(name, true));
        }
    }
}

/// 查询令牌是否处于管理员提权状态（High integrity）
fn is_token_elevated(token: HANDLE) -> Option<bool> {
    unsafe {
        let mut elevation = TOKEN_ELEVATION::default();
        let mut return_len = 0u32;
        GetTokenInformation(
            token,
            TokenElevation,
            Some(&mut elevation as *mut _ as *mut _),
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut return_len,
        )
        .ok()
        .map(|()| elevation.TokenIsElevated != 0)
    }
}

/// 当前进程是否以管理员权限（提权令牌）运行
pub fn is_current_process_elevated() -> bool {
    unsafe {
        let mut token = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_err() {
            return false;
        }
        let elevated = is_token_elevated(token).unwrap_or(false);
        let _ = CloseHandle(token);
        elevated
    }
}

/// 查询指定 PID 是否处于提权状态；若无权打开句柄或令牌则返回 `None`
pub fn is_pid_elevated(pid: u32) -> Option<bool> {
    unsafe {
        let proc = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut token = HANDLE::default();
        let res = OpenProcessToken(proc, TOKEN_QUERY, &mut token);
        let _ = CloseHandle(proc);
        if res.is_err() {
            return None;
        }
        let elevated = is_token_elevated(token);
        let _ = CloseHandle(token);
        elevated
    }
}

fn find_shell_pid() -> Option<u32> {
    let hwnd: HWND = unsafe { GetShellWindow() };
    if !hwnd.0.is_null() {
        let mut pid = 0u32;
        unsafe {
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
        }
        if pid != 0 {
            return Some(pid);
        }
    }
    let mut fallback = None;
    for_each_process(|exe, pid| {
        if fallback.is_none() && exe.eq_ignore_ascii_case("explorer.exe") {
            fallback = Some(pid);
        }
    });
    fallback
}

/// 桌面 Shell（`explorer.exe`）本身是否处于提权状态。
/// 当系统关闭了 UAC 或使用内置 `Administrator` 账号登录时，Shell 与用户正常启动的
/// Unity Hub 同处于高完整性级别，不存在跨完整性级别管道被拒的问题。
pub fn is_shell_elevated() -> bool {
    find_shell_pid()
        .and_then(is_pid_elevated)
        .unwrap_or(false)
}

/// 从提权进程中借用桌面 Shell（`explorer.exe`）的非提权主令牌拉起服务，
/// 确保服务运行在中完整性级别（Medium Integrity），普通权限的 Unity Hub 才能连接管道。
pub fn spawn_de_elevated(exe: &Path, arg: &str) -> Result<(), String> {
    let shell_pid =
        find_shell_pid().ok_or_else(|| "找不到桌面 Shell 进程 (explorer.exe)".to_string())?;
    if is_pid_elevated(shell_pid) == Some(true) {
        return Err("桌面 Shell 进程本身也处于提权状态，无法降权启动".to_string());
    }

    unsafe {
        let shell_proc = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, shell_pid)
            .map_err(|e| format!("打开 Shell 进程失败: {e}"))?;

        let mut shell_token = HANDLE::default();
        let open_tok = OpenProcessToken(shell_proc, TOKEN_DUPLICATE, &mut shell_token);
        let _ = CloseHandle(shell_proc);
        open_tok.map_err(|e| format!("获取 Shell 令牌失败: {e}"))?;

        let mut primary_token = HANDLE::default();
        let access = TOKEN_ACCESS_MASK(
            TOKEN_QUERY.0
                | TOKEN_DUPLICATE.0
                | TOKEN_ASSIGN_PRIMARY.0
                | TOKEN_ADJUST_DEFAULT.0
                | TOKEN_ADJUST_SESSIONID.0,
        );
        let dup = DuplicateTokenEx(
            shell_token,
            access,
            None,
            SecurityImpersonation,
            TokenPrimary,
            &mut primary_token,
        );
        let _ = CloseHandle(shell_token);
        dup.map_err(|e| format!("复制 Shell 主令牌失败: {e}"))?;

        let exe_wide = to_wide(exe.as_os_str());
        let cmdline = format!("\"{}\" {arg}", exe.display());
        let mut cmdline_wide = to_wide(OsStr::new(&cmdline));

        let si = STARTUPINFOW {
            cb: std::mem::size_of::<STARTUPINFOW>() as u32,
            dwFlags: STARTF_USESHOWWINDOW,
            wShowWindow: SW_HIDE.0 as u16,
            ..Default::default()
        };
        let mut pi = PROCESS_INFORMATION::default();

        let created = CreateProcessWithTokenW(
            primary_token,
            CREATE_PROCESS_LOGON_FLAGS(0),
            PCWSTR(exe_wide.as_ptr()),
            PWSTR(cmdline_wide.as_mut_ptr()),
            CREATE_NO_WINDOW,
            None,
            None,
            &si,
            &mut pi,
        );
        let _ = CloseHandle(primary_token);

        match created {
            Ok(()) => {
                let _ = CloseHandle(pi.hThread);
                let _ = CloseHandle(pi.hProcess);
                Ok(())
            }
            Err(e) => Err(format!("降权启动服务失败: {e}")),
        }
    }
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
    if is_current_process_elevated() && !is_shell_elevated() {
        log("WARNING: service started elevated (High integrity) while desktop shell is non-elevated; ordinary-privilege Unity Hub may get ACCESS_DENIED on named pipes");
    }

    // 当前用户 + 本机全部本地账户 + extra-users.txt 里的账户都占住管道：
    // CI / Jenkins 之类的 batchmode 进程往往跑在另一个 Windows 账户下。
    let mut spawned: HashSet<String> = HashSet::new();
    spawn_user_pipes(&mut spawned, &service_usernames());
    log(format!(
        "listening users: {}",
        spawned.iter().cloned().collect::<Vec<_>>().join(", ")
    ));

    thread::sleep(Duration::from_millis(400));
    let stop_file = state_dir().join("fake-guard.stop");
    let mut seen: HashSet<u32> = HashSet::new();
    let mut ticks = 0u32;

    loop {
        if stop_file.exists() {
            let _ = fs::remove_file(&stop_file);
            log("stop signal received, exiting");
            std::process::exit(0);
        }
        if ticks % 10 == 0 {
            kill_real_clients(&mut seen);
        }
        if ticks % 60 == 0 {
            let before = spawned.len();
            spawn_user_pipes(&mut spawned, &service_usernames());
            if spawned.len() > before {
                log(format!(
                    "new users joined: {}",
                    spawned.iter().cloned().collect::<Vec<_>>().join(", ")
                ));
            }
            let repaired = crate::hub_config::ensure_persisted_flags();
            if !repaired.is_empty() {
                log(format!(
                    "restored hub config flags in {}",
                    repaired.join(", ")
                ));
            }
        }
        ticks = ticks.wrapping_add(1);
        thread::sleep(Duration::from_millis(500));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn service_usernames_includes_current_user() {
        let users = service_usernames();
        assert!(users.contains(&user_name()), "当前用户不在监听列表: {users:?}");
    }

    #[test]
    fn local_users_enumerates_current_user() {
        let users = local_users();
        let me = user_name();
        assert!(
            users.iter().any(|u| u.eq_ignore_ascii_case(&me)),
            "当前用户 {me} 不在本地用户列表: {users:?}"
        );
    }

    #[test]
    fn pipe_sddl_converts() {
        let sd = pipe_security_descriptor();
        assert!(sd.is_some(), "SDDL 转换失败");
        if let Some(sd) = sd {
            unsafe {
                let _ = LocalFree(HLOCAL(sd.0));
            }
        }
    }
}
