//! The recording pill: a small always-on-top window that never takes focus.
//!
//! - Created from Rust (not `tauri.conf.json`): `focused(false)` in config
//!   only controls the initial focus, while `focusable(false)` keeps the
//!   window from being activated later. If the pill took focus, the paste
//!   would land in the pill instead of the user's app.
//! - Clicks pass through (`set_ignore_cursor_events(true)`).
//! - [`forward`] sends every [`PipelineEvent`] to the webviews as
//!   `pipeline://state` and drives the window's visibility: shown while a
//!   dictation runs and for its result toast, hidden at once on cancel.
//! - Positioned at the bottom-center of the primary monitor's work area
//!   (above the taskbar), recomputed on every show.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use openwispr_core::PipelineEvent;
use tauri::{
    AppHandle, Emitter, Manager, PhysicalPosition, WebviewUrl, WebviewWindow, WebviewWindowBuilder,
};

use crate::state::PIPELINE_EVENT;

/// Window label (also listed in `capabilities/default.json`).
pub const OVERLAY_LABEL: &str = "overlay";
const OVERLAY_URL: &str = "overlay.html";

/// Pill size in logical pixels.
const WIDTH: f64 = 280.0;
const HEIGHT: f64 = 64.0;
/// Gap between the pill and the bottom of the work area, in logical pixels.
const BOTTOM_MARGIN: f64 = 48.0;
/// How long the window stays up after the last result. `overlay.tsx` hides
/// its error / "copied" toast after 2.5 s; this leaves room for it.
const HIDE_DELAY: Duration = Duration::from_millis(3_000);

/// Managed visibility state. Every non-level event bumps the generation, so a
/// pending hide from an earlier dictation never hides a newer one.
#[derive(Debug, Default)]
pub struct Overlay {
    generation: AtomicU64,
}

impl Overlay {
    fn bump(&self) -> u64 {
        self.generation.fetch_add(1, Ordering::AcqRel) + 1
    }

    fn is_current(&self, generation: u64) -> bool {
        self.generation.load(Ordering::Acquire) == generation
    }
}

/// Creates the hidden pill window. Call once from `setup`.
pub fn build(app: &AppHandle) -> tauri::Result<()> {
    let window = WebviewWindowBuilder::new(app, OVERLAY_LABEL, WebviewUrl::App(OVERLAY_URL.into()))
        .title("OpenWispr")
        .inner_size(WIDTH, HEIGHT)
        .focusable(false)
        .focused(false)
        .always_on_top(true)
        .decorations(false)
        .transparent(true)
        .shadow(false)
        .skip_taskbar(true)
        .resizable(false)
        .visible(false)
        .build()?;
    window.set_ignore_cursor_events(true)?;
    #[cfg(windows)]
    no_activate::apply(&window);
    app.manage(Overlay::default());
    Ok(())
}

/// Emits `event` as `pipeline://state` and shows or hides the pill.
pub fn forward(app: &AppHandle, event: &PipelineEvent) {
    if let Err(err) = app.emit(PIPELINE_EVENT, event) {
        tracing::debug!(error = %err, "couldn't emit a pipeline event");
    }
    let Some(overlay) = app.try_state::<Overlay>() else {
        return;
    };
    match event {
        // ~20 Hz while recording; it never changes visibility.
        PipelineEvent::Level(_) => {}
        PipelineEvent::Cancelled => {
            overlay.bump();
            hide(app);
        }
        PipelineEvent::Inserted(_) | PipelineEvent::Failed(_) | PipelineEvent::NoSpeech => {
            let generation = overlay.bump();
            show(app);
            let app = app.clone();
            tauri::async_runtime::spawn(async move {
                tokio::time::sleep(HIDE_DELAY).await;
                if app
                    .try_state::<Overlay>()
                    .is_some_and(|overlay| overlay.is_current(generation))
                {
                    hide(&app);
                }
            });
        }
        PipelineEvent::RecordingStarted
        | PipelineEvent::Transcribing
        | PipelineEvent::Cleaning
        | PipelineEvent::Notice(_) => {
            overlay.bump();
            show(app);
        }
    }
}

fn window(app: &AppHandle) -> Option<WebviewWindow> {
    app.get_webview_window(OVERLAY_LABEL)
}

/// Positions and shows the pill without activating it. Window calls are
/// posted to the main thread, so this never blocks the caller.
fn show(app: &AppHandle) {
    let Some(window) = window(app) else {
        return;
    };
    let position = match window.primary_monitor() {
        Ok(Some(monitor)) => {
            let area = monitor.work_area();
            Some(bottom_center(
                (area.position.x, area.position.y),
                (area.size.width, area.size.height),
                monitor.scale_factor(),
            ))
        }
        Ok(None) => None,
        Err(err) => {
            tracing::debug!(error = %err, "couldn't read the primary monitor");
            None
        }
    };
    let run = app.run_on_main_thread(move || show_now(&window, position));
    if let Err(err) = run {
        tracing::debug!(error = %err, "couldn't show the overlay");
    }
}

fn hide(app: &AppHandle) {
    let Some(window) = window(app) else {
        return;
    };
    if let Err(err) = app.run_on_main_thread(move || hide_now(&window)) {
        tracing::debug!(error = %err, "couldn't hide the overlay");
    }
}

#[cfg(windows)]
fn show_now(window: &WebviewWindow, position: Option<PhysicalPosition<i32>>) {
    no_activate::show(window, position);
}

#[cfg(windows)]
fn hide_now(window: &WebviewWindow) {
    no_activate::hide(window);
}

#[cfg(not(windows))]
fn show_now(window: &WebviewWindow, position: Option<PhysicalPosition<i32>>) {
    if let Some(position) = position {
        if let Err(err) = window.set_position(position) {
            tracing::debug!(error = %err, "couldn't position the overlay");
        }
    }
    if let Err(err) = window.show() {
        tracing::debug!(error = %err, "couldn't show the overlay");
    }
}

#[cfg(not(windows))]
fn hide_now(window: &WebviewWindow) {
    if let Err(err) = window.hide() {
        tracing::debug!(error = %err, "couldn't hide the overlay");
    }
}

/// Top-left corner that centers the pill horizontally in the work area
/// (`origin`, `size`, physical pixels) and puts it [`BOTTOM_MARGIN`] above
/// its bottom edge. `scale` converts the logical pill size and margin.
fn bottom_center(origin: (i32, i32), size: (u32, u32), scale: f64) -> PhysicalPosition<i32> {
    let scale = if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    };
    let width = WIDTH * scale;
    let height = HEIGHT * scale;
    let x = f64::from(origin.0) + (f64::from(size.0) - width) / 2.0;
    let y = f64::from(origin.1) + f64::from(size.1) - height - BOTTOM_MARGIN * scale;
    // Rounded pixel coordinates are far inside the i32 range.
    PhysicalPosition::new(x.round() as i32, y.round() as i32)
}

/// `WS_EX_NOACTIVATE` fallback.
///
/// Checked against the pinned tao 0.38 (Tauri 2.13): `focusable(false)`
/// already adds `WS_EX_NOACTIVATE`, but after creation `WebviewWindow::show()`
/// calls `ShowWindow(SW_SHOW)`, which activates the window anyway and would
/// steal focus from the app being dictated into. So on Windows the pill is
/// shown with `SetWindowPos(.., SWP_NOACTIVATE | SWP_SHOWWINDOW)` and hidden
/// with `ShowWindow(SW_HIDE)`, and the style is re-asserted here in case a
/// tao update stops setting it.
///
/// Tauri's `show()`/`hide()` only flip tao's visibility flag (the webview is
/// not touched), so bypassing them is equivalent, except that tao keeps
/// thinking the window is hidden. Never call `show()`/`hide()` on the overlay
/// on Windows, or the two get out of sync.
#[cfg(windows)]
mod no_activate {
    use tauri::{PhysicalPosition, WebviewWindow};
    use windows::Win32::UI::WindowsAndMessaging::{
        GetWindowLongW, SetWindowLongW, SetWindowPos, ShowWindow, GWL_EXSTYLE, HWND_TOPMOST,
        SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW, SW_HIDE, WS_EX_NOACTIVATE,
    };

    pub fn apply(window: &WebviewWindow) {
        let hwnd = match window.hwnd() {
            Ok(hwnd) => hwnd,
            Err(err) => {
                tracing::warn!(error = %err, "couldn't get the overlay window handle");
                return;
            }
        };
        // SAFETY: `hwnd` is the live overlay window owned by this process.
        unsafe {
            let style = GetWindowLongW(hwnd, GWL_EXSTYLE);
            let no_activate = WS_EX_NOACTIVATE.0 as i32;
            if style & no_activate == 0 {
                SetWindowLongW(hwnd, GWL_EXSTYLE, style | no_activate);
            }
        }
    }

    pub fn show(window: &WebviewWindow, position: Option<PhysicalPosition<i32>>) {
        let Ok(hwnd) = window.hwnd() else {
            return;
        };
        let (x, y, mut flags) = match position {
            Some(position) => (position.x, position.y, SWP_NOSIZE),
            None => (0, 0, SWP_NOSIZE | SWP_NOMOVE),
        };
        flags |= SWP_NOACTIVATE | SWP_SHOWWINDOW;
        // SAFETY: `hwnd` is the live overlay window owned by this process.
        if let Err(err) = unsafe { SetWindowPos(hwnd, Some(HWND_TOPMOST), x, y, 0, 0, flags) } {
            tracing::debug!(error = %err, "couldn't show the overlay");
        }
    }

    pub fn hide(window: &WebviewWindow) {
        let Ok(hwnd) = window.hwnd() else {
            return;
        };
        // SAFETY: `hwnd` is the live overlay window owned by this process. The
        // return value is the previous visibility, not an error.
        let _ = unsafe { ShowWindow(hwnd, SW_HIDE) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pill_is_centered_above_the_work_area_bottom() {
        // 1920x1040 work area (40 px taskbar) at 100 %.
        let position = bottom_center((0, 0), (1920, 1040), 1.0);
        assert_eq!(position, PhysicalPosition::new(820, 1040 - 64 - 48));

        // 150 % on a secondary-origin monitor.
        let position = bottom_center((-2560, 100), (2560, 1380), 1.5);
        assert_eq!(position.x, -2560 + (2560 - 420) / 2);
        assert_eq!(position.y, 100 + 1380 - 96 - 72);
    }

    #[test]
    fn invalid_scale_falls_back_to_one() {
        assert_eq!(
            bottom_center((0, 0), (1000, 1000), f64::NAN),
            bottom_center((0, 0), (1000, 1000), 1.0)
        );
        assert_eq!(
            bottom_center((0, 0), (1000, 1000), 0.0),
            bottom_center((0, 0), (1000, 1000), 1.0)
        );
    }

    #[test]
    fn generations_only_match_the_newest_event() {
        let overlay = Overlay::default();
        let first = overlay.bump();
        assert!(overlay.is_current(first));
        let second = overlay.bump();
        assert!(!overlay.is_current(first));
        assert!(overlay.is_current(second));
    }
}
