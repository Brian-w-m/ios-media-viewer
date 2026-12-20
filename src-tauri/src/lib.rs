mod media;
mod scanner;

// Learn more about Tauri commands at https://tauri.app/develop/calling-rust/
#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .manage(scanner::ScanControl::default())
        .plugin(tauri_plugin_dialog::init())
        .invoke_handler(tauri::generate_handler![
            scanner::scan_library,
            scanner::cancel_scan,
            scanner::list_library_assets,
            media::get_asset_preview,
            media::get_asset_image_path,
            media::get_asset_video_path
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
