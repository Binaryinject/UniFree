//! 验证 install / uninstall / restore 链路，并测量每一步耗时。
//!
//!   cd src-tauri && cargo run --example restore_check
//!
//! 重点看 install 是否在几秒内返回，以及服务进程是否正常存活。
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

    let pid_file = unifree_lib::scanner::hub_app_data()
        .join("fake-guard")
        .join("service.pid");
    let pid = std::fs::read_to_string(&pid_file)
        .map(|s| s.trim().to_string())
        .unwrap_or_else(|_| "none".to_string());
    println!("service pid: {pid}");

    println!("\n=== legacy report ===");
    println!("{}", unifree_lib::fake_guard::legacy_report());
}
