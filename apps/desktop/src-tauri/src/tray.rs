//! Tray icon and menu. This is a tray app: the Settings window only hides on
//! close, and the tray's **Quit** is the only way to exit.
//!
//! Menu: Open Settings, Start/Stop dictation, Engine (Local / Cloud), Quit.
//! Left-clicking the icon also opens Settings.

use openwispr_core::{PipelineEvent, SttEngine};
use tauri::menu::{CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem, Submenu};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Manager, Wry};

use crate::commands::SettingsSnapshot;
use crate::hotkey::HotkeyController;
use crate::state::{self, AppState};

pub const TRAY_ID: &str = "openwispr";
/// Sent to the webviews with a [`SettingsSnapshot`] after the tray changed a
/// setting, so an open Settings window can refresh.
pub const SETTINGS_CHANGED_EVENT: &str = "settings://changed";

const OPEN_SETTINGS: &str = "open-settings";
const TOGGLE_DICTATION: &str = "toggle-dictation";
const ENGINE_LOCAL: &str = "engine-local";
const ENGINE_CLOUD: &str = "engine-cloud";
const QUIT: &str = "quit";

const START_LABEL: &str = "Start dictation";
const STOP_LABEL: &str = "Stop dictation";
const BUSY_LABEL: &str = "Transcribing…";

/// Menu items that change at runtime. Managed state.
pub struct TrayMenu {
    toggle: MenuItem<Wry>,
    local: CheckMenuItem<Wry>,
    cloud: CheckMenuItem<Wry>,
}

/// Builds the tray icon. Call once from `setup`, after `AppState` is managed.
pub fn build(app: &AppHandle) -> tauri::Result<()> {
    let engine = app.state::<AppState>().settings().stt.engine;

    let open = MenuItem::with_id(app, OPEN_SETTINGS, "Open Settings", true, None::<&str>)?;
    let toggle = MenuItem::with_id(app, TOGGLE_DICTATION, START_LABEL, true, None::<&str>)?;
    let local = CheckMenuItem::with_id(
        app,
        ENGINE_LOCAL,
        "Local",
        true,
        engine == SttEngine::Local,
        None::<&str>,
    )?;
    let cloud = CheckMenuItem::with_id(
        app,
        ENGINE_CLOUD,
        "Cloud",
        true,
        engine == SttEngine::Cloud,
        None::<&str>,
    )?;
    let engines = Submenu::with_items(app, "Engine", true, &[&local, &cloud])?;
    let separator = PredefinedMenuItem::separator(app)?;
    let quit = MenuItem::with_id(app, QUIT, "Quit OpenWispr", true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&open, &toggle, &engines, &separator, &quit])?;

    let mut builder = TrayIconBuilder::with_id(TRAY_ID)
        .menu(&menu)
        .tooltip("OpenWispr")
        .show_menu_on_left_click(false)
        .on_menu_event(on_menu_event)
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                crate::show_settings(tray.app_handle());
            }
        });
    match app.default_window_icon() {
        Some(icon) => builder = builder.icon(icon.clone()),
        None => tracing::warn!("no app icon is bundled; the tray icon will be blank"),
    }
    builder.build(app)?;

    app.manage(TrayMenu {
        toggle,
        local,
        cloud,
    });
    Ok(())
}

fn on_menu_event(app: &AppHandle, event: MenuEvent) {
    match event.id().as_ref() {
        OPEN_SETTINGS => crate::show_settings(app),
        TOGGLE_DICTATION => {
            if let (Some(controller), Some(state)) = (
                app.try_state::<HotkeyController>(),
                app.try_state::<AppState>(),
            ) {
                controller.toggle(&state);
            }
        }
        ENGINE_LOCAL => set_engine(app, SttEngine::Local),
        ENGINE_CLOUD => set_engine(app, SttEngine::Cloud),
        QUIT => app.exit(0),
        _ => {}
    }
}

/// Saves `stt.engine` like the Settings window would, then re-syncs the
/// check marks (the menu toggles a clicked item on its own).
fn set_engine(app: &AppHandle, engine: SttEngine) {
    let Some(state) = app.try_state::<AppState>() else {
        return;
    };
    let saved = {
        let _saving = state.lock_saves();
        let mut settings = state.settings();
        if settings.stt.engine == engine {
            Ok(false)
        } else {
            settings.stt.engine = engine;
            state::validate(&mut settings).and_then(|()| state.persist(settings).map(|()| true))
        }
    };
    match saved {
        Ok(true) => {
            let snapshot = SettingsSnapshot {
                settings: state.settings(),
                warning: state.load_warning(),
            };
            if let Err(err) = app.emit(SETTINGS_CHANGED_EVENT, snapshot) {
                tracing::debug!(error = %err, "couldn't emit the settings change");
            }
        }
        Ok(false) => {}
        Err(err) => tracing::warn!(error = %err, "couldn't switch the engine from the tray"),
    }
    sync_engine(app, state.settings().stt.engine);
}

/// Sets the Engine check marks to `engine`. Call after any settings save.
pub fn sync_engine(app: &AppHandle, engine: SttEngine) {
    let Some(menu) = app.try_state::<TrayMenu>() else {
        return;
    };
    for (item, checked) in [
        (&menu.local, engine == SttEngine::Local),
        (&menu.cloud, engine == SttEngine::Cloud),
    ] {
        if let Err(err) = item.set_checked(checked) {
            tracing::debug!(error = %err, "couldn't update the engine menu");
        }
    }
}

/// Keeps the Start/Stop item in step with the dictation.
pub fn on_pipeline_event(app: &AppHandle, event: &PipelineEvent) {
    let (label, enabled) = match event {
        PipelineEvent::RecordingStarted => (STOP_LABEL, true),
        PipelineEvent::Transcribing => (BUSY_LABEL, false),
        PipelineEvent::Cancelled
        | PipelineEvent::Inserted(_)
        | PipelineEvent::Failed(_)
        | PipelineEvent::NoSpeech => (START_LABEL, true),
        PipelineEvent::Level(_) | PipelineEvent::Cleaning | PipelineEvent::Notice(_) => return,
    };
    let Some(menu) = app.try_state::<TrayMenu>() else {
        return;
    };
    let item = menu.toggle.clone();
    // Posted, not blocking: events also arrive from worker threads.
    let posted = app.run_on_main_thread(move || {
        if let Err(err) = item
            .set_text(label)
            .and_then(|()| item.set_enabled(enabled))
        {
            tracing::debug!(error = %err, "couldn't update the dictation menu item");
        }
    });
    if let Err(err) = posted {
        tracing::debug!(error = %err, "couldn't update the dictation menu item");
    }
}
