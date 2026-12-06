#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    if let Some(code) = task_center_desktop::uninstall_cleanup_exit_code() { std::process::exit(code); }
    task_center_desktop::builder()
        .run(tauri::generate_context!())
        .expect("无法启动任务中心");
}
