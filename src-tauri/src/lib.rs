pub mod app_config;
pub mod commands;
pub mod fake_guard;
pub mod fake_service;
pub mod hub_config;
pub mod process_util;
pub mod scanner;
pub mod updater;

pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_process::init())
        .invoke_handler(tauri::generate_handler![
            commands::get_platform,
            commands::scan_unity_editors,
            commands::get_fake_guard_status,
            commands::install_fake_guard,
            commands::uninstall_fake_guard,
            commands::detect_legacy_upgrade,
            commands::restore_all_editors,
            commands::cleanup_legacy_files,
            commands::is_hub4_installed,
            commands::get_hub_config_status,
            commands::get_hub_config_flags,
            commands::apply_hub_config,
            commands::check_admin,
            commands::relaunch_as_admin,
            commands::check_process,
            commands::kill_process,
            commands::launch_hub,
            commands::open_browser,
            commands::get_hub_path,
            commands::get_hub_install_status,
            commands::select_hub_path,
            commands::reset_hub_path,
            commands::get_editor_scan_paths,
            commands::add_editor_scan_path,
            commands::remove_editor_scan_path,
            commands::check_update,
            commands::download_update,
            commands::cancel_update_download,
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
