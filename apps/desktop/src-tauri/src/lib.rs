//! OpenWispr desktop shell. Tray, overlay and the hotkey handler are wired in later subtasks.

use std::sync::Arc;

use openwispr_core::PipelineEvent;
use tauri::{Emitter, Manager};

/// cpal microphone capture (`Recorder`).
pub mod audio;
/// `#[tauri::command]` handlers for the settings and history windows.
pub mod commands;
/// Clipboard and enigo keyboard adapters for `PasteInserter`.
pub mod insert;
/// API keys in the OS credential store (keyring).
pub mod secrets;
/// Managed `AppState`: settings, pipeline, recorder, engines, hotkey.
pub mod state;
/// whisper-rs local transcription (`Transcriber`).
pub mod stt_local;

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let builder = tauri::Builder::default();
    #[cfg(desktop)]
    let builder = builder.plugin(tauri_plugin_global_shortcut::Builder::new().build());
    builder
        .plugin(tauri_plugin_clipboard_manager::init())
        .setup(|app| {
            let handle = app.handle().clone();
            let forward: openwispr_core::EventHandler = Arc::new(move |event: &PipelineEvent| {
                if let Err(err) = handle.emit(state::PIPELINE_EVENT, event) {
                    tracing::debug!(error = %err, "couldn't emit a pipeline event");
                }
            });
            let state = state::AppState::new(app.handle(), forward)?;
            app.manage(state);
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::get_settings,
            commands::update_settings,
            commands::set_hotkey,
            commands::suspend_hotkey,
            commands::resume_hotkey,
            commands::list_input_devices,
            commands::test_microphone,
            commands::list_models,
            commands::download_model,
            commands::delete_model,
            commands::set_api_key,
            commands::has_api_key,
            commands::delete_api_key,
            commands::get_history,
            commands::delete_history_entry,
            commands::clear_history,
            commands::copy_text,
        ])
        .run(tauri::generate_context!())
        .expect("error while running OpenWispr");
}
