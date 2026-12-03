#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    // 隐藏服务模式：由登录自启拉起，冒充 Unity 的 licensing client 并看护真 client。
    // 走这个分支时完全不初始化 Tauri，也不建窗口（macOS 上同样不初始化 AppKit，无 Dock 图标）。
    #[cfg(any(windows, target_os = "macos"))]
    if std::env::args().any(|a| a == "--service") {
        unifree_lib::fake_service::run();
    }

    // 诊断模式：逐个尝试连接自己创建的管道/Socket 并写入日志，用于排查权限与连通性问题。
    #[cfg(any(windows, target_os = "macos"))]
    if std::env::args().any(|a| a == "--probe") {
        unifree_lib::fake_service::probe();
    }

    unifree_lib::run();
}
