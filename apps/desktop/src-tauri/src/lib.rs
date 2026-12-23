//! OpenWispr desktop shell: a tray app with a global dictation hotkey, a
//! non-focusable recording pill and a Settings window that hides on close.

use std::sync::Arc;

use openwispr_core::PipelineEvent;
use tauri::{AppHandle, Manager, RunEvent, Window, WindowEvent};

/// cpal microphone capture (`Recorder`).
pub mod audio;
/// `#[tauri::command]` handlers for the settings and history windows.
pub mod commands;
/// Global hotkey handler: `HotkeyMachine` events, Esc cancel, max-duration timer.
#[cfg(desktop)]
pub mod hotkey;
/// Clipboard and enigo keyboard adapters for `PasteInserter`.
pub mod insert;
/// The always-on-top, non-focusable recording pill.
#[cfg(desktop)]
pub mod overlay;
/// API keys in the OS credential store (keyring).
pub mod secrets;
/// Managed `AppState`: settings, pipeline, recorder, engines, hotkey.
pub mod state;
/// whisper-rs local transcription (`Transcriber`).
pub mod stt_local;
/// Tray icon and menu (the only way to quit).
#[cfg(desktop)]
pub mod tray;

/// Label of the Settings / History window (`tauri.conf.json`).
pub const MAIN_WINDOW: &str = "main";

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let builder = tauri::Builder::default();
    // single-instance goes first: a second launch hands its arguments to the
    // running instance (which shows Settings) and exits before it touches
    // the hotkey or the tray.
    #[cfg(desktop)]
    let builder = builder
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            show_settings(app);
        }))
        .plugin(
            tauri_plugin_global_shortcut::Builder::new()
                .with_handler(hotkey::handle_shortcut)
                .build(),
        );
    let app = builder
        .plugin(tauri_plugin_clipboard_manager::init())
        .setup(|app| {
            setup(app.handle())?;
            Ok(())
        })
        .on_window_event(on_window_event)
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
        .build(tauri::generate_context!())
        .expect("error while building OpenWispr");
    app.run(|_app, event| {
        // Closing windows never ends the app (only tray Quit, which passes an
        // exit code, does).
        if let RunEvent::ExitRequested {
            code: None, api, ..
        } = event
        {
            api.prevent_exit();
        }
    });
}

/// Loads the state, then wires the overlay, tray and hotkey.
fn setup(app: &AppHandle) -> Result<(), String> {
    let handle = app.clone();
    let forward: openwispr_core::EventHandler =
        Arc::new(move |event: &PipelineEvent| on_pipeline_event(&handle, event));
    let state = state::AppState::new(app, forward)?;

    let mut needs_attention = false;
    if let Some(warning) = state.load_warning() {
        // The message names the problem (corrupt / newer file), not its content.
        tracing::warn!(%warning, "settings file problem; using defaults");
        needs_attention = true;
    }
    if let Err(err) = secrets::store_status() {
        tracing::error!(error = %err, "the OS credential store is unavailable; API keys can't be used");
    }
    state.warm_local_model();
    app.manage(state);

    #[cfg(desktop)]
    {
        app.manage(hotkey::HotkeyController::new(app));
        // The overlay and tray exist before the hotkey can fire.
        overlay::build(app).map_err(|err| format!("Couldn't create the overlay: {err}"))?;
        tray::build(app).map_err(|err| format!("Couldn't create the tray icon: {err}"))?;
        let state = app.state::<state::AppState>();
        if hotkey::register_saved(app, &state).is_err() {
            // The error is now the Settings warning; open Settings so the
            // user picks another combination.
            needs_attention = true;
        }
    }

    if needs_attention {
        show_settings(app);
    }
    Ok(())
}

/// Fans every pipeline event out to the webviews, the overlay, the tray and
/// the hotkey worker. Runs on whichever thread produced the event; nothing
/// here blocks.
fn on_pipeline_event(app: &AppHandle, event: &PipelineEvent) {
    #[cfg(desktop)]
    {
        overlay::forward(app, event);
        tray::on_pipeline_event(app, event);
        // A cancel or failure may have bypassed the hotkey worker (stream
        // error, suspended hotkey): make sure Esc isn't left registered.
        if matches!(event, PipelineEvent::Cancelled | PipelineEvent::Failed(_)) {
            if let Some(controller) = app.try_state::<hotkey::HotkeyController>() {
                controller.sync_escape();
            }
        }
    }
    #[cfg(not(desktop))]
    {
        use tauri::Emitter;
        if let Err(err) = app.emit(state::PIPELINE_EVENT, event) {
            tracing::debug!(error = %err, "couldn't emit a pipeline event");
        }
    }
}

/// Closing Settings hides it; the app keeps running in the tray.
fn on_window_event(window: &Window, event: &WindowEvent) {
    if window.label() != MAIN_WINDOW {
        return;
    }
    if let WindowEvent::CloseRequested { api, .. } = event {
        api.prevent_close();
        if let Err(err) = window.hide() {
            tracing::warn!(error = %err, "couldn't hide the settings window");
        }
    }
}

/// Shows, restores and focuses the Settings window.
pub fn show_settings(app: &AppHandle) {
    let Some(window) = app.get_webview_window(MAIN_WINDOW) else {
        tracing::warn!("the settings window is missing");
        return;
    };
    let result = window
        .unminimize()
        .and_then(|()| window.show())
        .and_then(|()| window.set_focus());
    if let Err(err) = result {
        tracing::warn!(error = %err, "couldn't show the settings window");
    }
}
