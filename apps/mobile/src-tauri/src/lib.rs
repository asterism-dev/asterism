#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let builder = tauri::Builder::default().plugin(tauri_plugin_secure_keystore::init());
    #[cfg(mobile)]
    let builder = builder.plugin(tauri_plugin_barcode_scanner::init());
    if let Err(e) = builder.run(tauri::generate_context!()) {
        eprintln!("asterism: {e}");
        std::process::exit(1);
    }
}
