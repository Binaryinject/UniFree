//! macOS 后端：Unix Domain Socket + libproc + flock 单实例锁 + inode 防抢占自愈。

use std::collections::{BTreeSet, HashSet};
use std::fs;
use std::io::{Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::thread;
use std::time::Duration;

use serde_json::{json, Value};

use super::{log, process_frames, state_dir, user_name, VERSION_SUFFIXES};

/// macOS 真 licensing client 的可执行文件名（含 2.x 遗留包装脚本使用的 `.real`）
const REAL_CLIENT_NAMES: [&str; 2] = ["Unity.Licensing.Client", "Unity.Licensing.Client.real"];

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
        libc::signal(
            libc::SIGTERM,
            handle_stop_signal as *const () as libc::sighandler_t,
        );
        libc::signal(
            libc::SIGINT,
            handle_stop_signal as *const () as libc::sighandler_t,
        );
    }
}

fn raw_hostname() -> String {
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

fn run_cmd_trimmed(program: &str, args: &[&str]) -> Option<String> {
    let out = std::process::Command::new(program).args(args).output().ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (!text.is_empty()).then_some(text)
}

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

fn en0_mac() -> Option<String> {
    let out = run_cmd_trimmed("/sbin/ifconfig", &["en0"])?;
    for line in out.lines() {
        if let Some(mac) = line.trim().strip_prefix("ether ") {
            let mac = mac.split_whitespace().next()?.trim();
            if !mac.is_empty() {
                return Some(mac.to_string());
            }
        }
    }
    None
}

fn system_language() -> String {
    if let Some(raw) = run_cmd_trimmed("/usr/bin/defaults", &["read", "-g", "AppleLocale"]) {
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

fn os_numeric(ver: &str) -> String {
    let mut parts = ver.split('.').filter_map(|p| p.parse::<u32>().ok());
    let major = parts.next().unwrap_or(15);
    let minor = parts.next().unwrap_or(0);
    let patch = parts.next().unwrap_or(0);
    format!("{major}{minor:02}{patch:02}")
}

pub(super) fn handshake_context() -> Value {
    static CACHED: OnceLock<Value> = OnceLock::new();
    CACHED
        .get_or_init(|| {
            let raw_host = raw_hostname();
            let short_host = raw_host
                .strip_suffix(".local")
                .unwrap_or(&raw_host)
                .to_string();
            let device_model = run_cmd_trimmed("/usr/sbin/sysctl", &["-n", "hw.model"])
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
            let binding5 = en0_mac().unwrap_or_else(|| "00:00:00:00:00:00".to_string());

            json!({
                "DeviceName": raw_host,
                "DeviceModel": device_model,
                "PhysicalMemoryMB": mem_mb,
                "SystemLanguageISO": system_language(),
                "ProcessorCount": cpu_count,
                "ProcessorType": cpu_type,
                "OperatingSystem": format!("Mac OS X {os_ver}"),
                "OperatingSystemNumeric": os_numeric(&os_ver),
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
    let len = unsafe { proc_pidpath(pid, path_buf.as_mut_ptr().cast(), path_buf.len() as u32) };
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
    list_all_pids().into_iter().any(|pid| {
        pid != me
            && pid_exe_name(pid)
                .map(|exe| exe.eq_ignore_ascii_case(name))
                .unwrap_or(false)
    })
}

fn kill_processes_by_name_sig(name: &str, signal: libc::c_int) -> usize {
    let mut killed = 0usize;
    let me = std::process::id() as libc::pid_t;
    for pid in list_all_pids() {
        if pid != me
            && pid_exe_name(pid)
                .map(|exe| exe.eq_ignore_ascii_case(name))
                .unwrap_or(false)
            && unsafe { libc::kill(pid, signal) } == 0
        {
            killed += 1;
        }
    }
    killed
}

pub fn kill_processes_by_name(name: &str) -> usize {
    kill_processes_by_name_sig(name, libc::SIGTERM)
}

pub fn kill_processes_by_name_force(name: &str) -> usize {
    kill_processes_by_name_sig(name, libc::SIGKILL)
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
        if REAL_CLIENT_NAMES
            .iter()
            .any(|n| exe.eq_ignore_ascii_case(n))
        {
            let pid_u32 = pid as u32;
            if !seen.contains(&pid_u32) && unsafe { libc::kill(pid, libc::SIGKILL) } == 0 {
                log(format!("killed real client {exe} pid={pid}"));
                killed += 1;
                seen.insert(pid_u32);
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

        let notify_a = format!("{base}-notifications{suffix}");
        out.push((
            notify_a.clone(),
            PathBuf::from(format!("/tmp/{notify_a}.sock")),
            true,
        ));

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


/// 本机所有本地用户（UID >= 500，排除 `_` 开头的系统守护账户）。
/// macOS 的 socket 名是 `Unity-LicenseClient-<user>`，CI / batchmode 若以
/// 另一个本地账户运行，就需要为那个账户名也占住端点。
fn local_users() -> Vec<String> {
    let mut names = Vec::new();
    unsafe {
        libc::setpwent();
        loop {
            let pw = libc::getpwent();
            if pw.is_null() {
                break;
            }
            let uid = (*pw).pw_uid;
            // 普通本地账户 UID 从 500/501 起；`nobody`(65534 / -2) 等排除
            if !(*pw).pw_name.is_null() && uid >= 500 && uid < 65000 {
                let name = std::ffi::CStr::from_ptr((*pw).pw_name)
                    .to_string_lossy()
                    .trim()
                    .to_string();
                if !name.is_empty() && !name.starts_with('_') {
                    names.push(name);
                }
            }
        }
        libc::endpwent();
    }
    names
}

/// 读取 `extra-users.txt`（`#` 开头为注释，每行一个用户名）。
/// 先读服务账户自己的 `~/Library/Application Support/UnityHub/fake-guard/extra-users.txt`，
/// 再读机器级的 `/Library/Application Support/UniFree/extra-users.txt`。
fn extra_users() -> Vec<String> {
    let paths = vec![
        state_dir().join("extra-users.txt"),
        PathBuf::from("/Library/Application Support/UniFree/extra-users.txt"),
    ];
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

/// 为新增用户名创建其全部 socket（api + notifications × VERSION_SUFFIXES）。
fn spawn_user_sockets(
    spawned: &mut HashSet<String>,
    users: &[String],
    sockets: &mut Vec<ManagedSocket>,
) {
    for user in users {
        if !spawned.insert(user.clone()) {
            continue;
        }
        for (name, path, notify) in endpoints(user) {
            let mut sock = ManagedSocket::new(name, path, notify);
            sock.bind_and_spawn();
            sockets.push(sock);
        }
    }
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

    fn bind_and_spawn(&mut self) -> bool {
        let _ = fs::remove_file(&self.path);
        let listener = match UnixListener::bind(&self.path) {
            Ok(l) => l,
            Err(e) => {
                log(format!("bind socket {} failed: {e}", self.path.display()));
                return false;
            }
        };
        // 同机其他本地账户（如 CI 的 jenkins）也要能连上：socket 需对其它用户可读写
        let _ = fs::set_permissions(&self.path, fs::Permissions::from_mode(0o666));
        let _ = listener.set_nonblocking(true);

        self.ino = fs::metadata(&self.path).map(|m| m.ino()).ok();
        let my_gen = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
        let gen_ref = Arc::clone(&self.generation);
        let name = self.name.clone();
        let notify_only = self.notify_only;

        log(format!("listening {}", self.path.display()));
        thread::spawn(move || accept_loop(listener, name, notify_only, gen_ref, my_gen));
        true
    }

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
        if STOP_REQUESTED.load(Ordering::SeqCst) || generation.load(Ordering::SeqCst) != my_gen {
            return;
        }

        let mut pfd = libc::pollfd {
            fd,
            events: libc::POLLIN,
            revents: 0,
        };
        if unsafe { libc::poll(&mut pfd, 1, 500) } <= 0 {
            continue;
        }

        loop {
            match listener.accept() {
                Ok((stream, _)) => {
                    let _ = stream.set_nonblocking(false);
                    let peer_name = name.clone();
                    thread::spawn(move || serve_unix_connection(stream, &peer_name, notify_only));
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
    if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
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
            Ok(_) => log(format!("probe {name} ({}) => OK", path.display())),
            Err(e) => log(format!("probe {name} ({}) => FAIL ({e})", path.display())),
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

    let mut seen: HashSet<u32> = HashSet::new();
    if kill_real_clients(&mut seen) > 0 {
        thread::sleep(Duration::from_millis(200));
    }

    // 当前用户 + 本机所有本地用户 + extra-users.txt：CI / batchmode 可能以另一个账户运行。
    let mut spawned: HashSet<String> = HashSet::new();
    let mut sockets: Vec<ManagedSocket> = Vec::new();
    spawn_user_sockets(&mut spawned, &service_usernames(), &mut sockets);
    log(format!(
        "listening users: {}",
        spawned.iter().cloned().collect::<Vec<_>>().join(", ")
    ));

    let stop_file = state_dir().join("fake-guard.stop");
    let mut ticks = 0u32;
    loop {
        if STOP_REQUESTED.load(Ordering::SeqCst) || stop_file.exists() {
            break;
        }
        if ticks % 6 == 0 {
            // 每 30 秒重新枚举本地用户，新出现的账户自动补建 socket
            let before = spawned.len();
            spawn_user_sockets(&mut spawned, &service_usernames(), &mut sockets);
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
        if kill_real_clients(&mut seen) > 0 {
            thread::sleep(Duration::from_millis(100));
        }
        for sock in &mut sockets {
            sock.ensure_bound();
        }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn endpoints_cover_all_suffixes_for_a_user() {
        // 6 个版本后缀 ×（api + notifications）+ 额外 5 个 "-notifications" 变体 = 17
        assert_eq!(endpoints("alice").len(), 17);
        assert!(endpoints("alice")
            .iter()
            .any(|(n, p, _)| n == "Unity-LicenseClient-alice" && p.ends_with("Unity-LicenseClient-alice.sock")));
    }

    #[test]
    fn service_usernames_include_current_user_and_local_users() {
        let names = service_usernames();
        let me = user_name();
        assert!(names.contains(&me), "current user {me} missing from {names:?}");
        for u in local_users() {
            assert!(names.contains(&u), "local user {u} missing");
        }
        // 去重且排序
        let mut sorted = names.clone();
        sorted.sort();
        sorted.dedup();
        assert_eq!(sorted, names);
    }

    #[test]
    fn helpers_parse_versions_and_ioreg() {
        assert_eq!(os_numeric("15.3.1"), "150301");
        assert_eq!(os_numeric("27.2.1"), "270201");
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
