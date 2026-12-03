//! 验证 install / uninstall / restore 链路，并测量每一步耗时。
//!
//!   cd src-tauri && cargo run --example restore_check
//!
//! 重点看 install 是否在几秒内返回（曾经因为等待常驻看门狗退出而永久阻塞）。
use std::time::Instant;

fn main() {
    println!("=== status before ===");
    println!("{}", unifree_lib::fake_guard::status());

    let t = Instant::now();
    match unifree_lib::fake_guard::install() {
        Ok(msg) => println!("install ok ({:?}): {msg}", t.elapsed()),
        Err(e) => println!("install failed ({:?}): {e}", t.elapsed()),
    }

    println!("\n=== status after install ===");
    println!("{}", unifree_lib::fake_guard::status());

    // 给看门狗一点时间拉起 fake-client
    std::thread::sleep(std::time::Duration::from_secs(6));
    let guard = std::process::Command::new("powershell")
        .args([
            "-NoProfile",
            "-Command",
            "$g=(Get-CimInstance Win32_Process | Where-Object { $_.CommandLine -match 'fake-guard\\.ps1' }).ProcessId; \
             $c=(Get-CimInstance Win32_Process | Where-Object { $_.CommandLine -match 'fake-client\\.mjs' }).ProcessId; \
             \"guard=$g client=$c\"",
        ])
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default();
    println!("processes: {guard}");

    println!("\n=== legacy report ===");
    println!("{}", unifree_lib::fake_guard::legacy_report());
}
