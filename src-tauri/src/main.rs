#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    // 隐藏服务模式：由登录自启拉起，冒充 Unity 的 licensing client 并看护真 client。
    // 走这个分支时完全不初始化 Tauri，也不建窗口。
    #[cfg(windows)]
    if std::env::args().any(|a| a == "--service") {
        unifree_lib::fake_service::run();
    }

    // 诊断模式：逐个尝试连接自己创建的管道并打印 Win32 错误码，用于排查权限问题。
    #[cfg(windows)]
    if std::env::args().any(|a| a == "--probe") {
        unifree_lib::fake_service::probe();
    }

    unifree_lib::run();
}
