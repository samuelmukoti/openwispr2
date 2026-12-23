//! OpenWispr desktop shell. Plugins, state, tray, overlay and commands are wired in later subtasks.

/// cpal microphone capture (`Recorder`).
pub mod audio;
/// whisper-rs local transcription (`Transcriber`).
pub mod stt_local;

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_clipboard_manager::init())
        .run(tauri::generate_context!())
        .expect("error while running OpenWispr");
}
