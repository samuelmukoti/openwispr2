//! Global hotkey adapter: feeds [`HotkeyMachine`] from the
//! `tauri-plugin-global-shortcut` handler and executes the returned
//! [`Action`]s on the recorder and the pipeline.
//!
//! - The plugin calls [`handle_shortcut`] on the main thread for every
//!   registered shortcut. `ShortcutState::Pressed` / `Released` become
//!   [`HotkeyEvent::Pressed`] / [`HotkeyEvent::Released`]. The handler only
//!   advances the machine and queues the action. It never calls into the
//!   plugin, the recorder or the pipeline.
//! - One worker task (`tauri::async_runtime::spawn`) runs the queued actions
//!   in order, so the Start and Cancel of a quick tap can't be reordered. The
//!   action is queued while the machine lock is held, so queue order always
//!   matches transition order.
//! - Esc is a cancel shortcut, registered only while recording in toggle mode
//!   (and for recordings started from the tray). In hold mode the user is
//!   holding the hotkey's modifiers, so Esc arrives as e.g. Ctrl+Shift+Esc
//!   (Task Manager) and a bare `Escape` shortcut would never match. The worker
//!   registers and unregisters it, outside the plugin callback, to avoid
//!   re-entering the plugin.
//! - Each recording gets a timer that fires [`HotkeyEvent::MaxDurationReached`]
//!   after `maxRecordingSeconds`. It never synthesizes `Pressed`/`Released`.
//! - The dictation hotkey itself is registered through
//!   [`HotkeyRegistration`](crate::state::HotkeyRegistration). The commands
//!   return its errors to Settings, and [`register_saved`] reports a startup
//!   failure as the Settings warning.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use openwispr_core::{Action, HotkeyEvent, HotkeyMachine, Mode, Phase};
use tauri::async_runtime::{self, JoinHandle};
use tauri::{AppHandle, Manager};
use tauri_plugin_global_shortcut::{
    Code, GlobalShortcutExt, Shortcut, ShortcutEvent, ShortcutState,
};
use tokio::sync::mpsc;

use crate::state::{self, AppState};

/// One unit of work for the worker, queued in machine-transition order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Job {
    /// Execute `action`. `escape` says whether Esc should be registered
    /// afterwards. `since_ms` is the start of the current recording; it is
    /// only meaningful for [`Action::StartRecording`].
    Run {
        action: Action,
        escape: bool,
        since_ms: u64,
    },
    /// Unregister Esc unless a recording is in progress. Sent after a cancel
    /// or failure that bypassed the worker (stream error, `suspend_hotkey`).
    SyncEscape,
}

/// Managed state (`app.manage`) that connects the plugin handler, the tray
/// and the max-duration timers to the worker.
pub struct HotkeyController {
    epoch: Instant,
    escape: Shortcut,
    /// `true` while Esc is registered as the cancel shortcut.
    escape_active: Arc<AtomicBool>,
    jobs: mpsc::UnboundedSender<Job>,
}

impl HotkeyController {
    /// Spawns the worker. Call from `setup`, after `AppState` is managed.
    pub fn new(app: &AppHandle) -> Self {
        let (jobs, queue) = mpsc::unbounded_channel();
        let escape = Shortcut::new(None, Code::Escape);
        let escape_active = Arc::new(AtomicBool::new(false));
        let worker = Worker {
            app: app.clone(),
            escape: EscapeKey {
                shortcut: escape,
                active: Arc::clone(&escape_active),
                registered: false,
            },
            timer: None,
            started: None,
        };
        async_runtime::spawn(worker.run(queue));
        Self {
            epoch: Instant::now(),
            escape,
            escape_active,
            jobs,
        }
    }

    /// Monotonic milliseconds for the machine's injected clock.
    fn now_ms(&self) -> u64 {
        u64::try_from(self.epoch.elapsed().as_millis()).unwrap_or(u64::MAX)
    }

    /// Feeds `event` to the machine and queues the resulting action.
    pub fn feed(&self, state: &AppState, event: HotkeyEvent) {
        let mut machine = lock(&state.machine);
        let action = machine.on(event, self.now_ms());
        let toggle = machine.mode() == Mode::Toggle;
        self.dispatch(&machine, action, toggle);
    }

    /// Tray "Start/Stop dictation".
    ///
    /// - Idle: starts a toggle-style recording, whatever the mode. A synthetic
    ///   press + release in toggle mode leaves `key_down` clear, so the next
    ///   physical hotkey press isn't mistaken for key-repeat.
    /// - Recording: the same transition as the max-duration auto-stop (stop
    ///   and process in either mode, physical key state untouched).
    /// - Processing: ignored (busy).
    pub fn toggle(&self, state: &AppState) {
        let mut machine = lock(&state.machine);
        let now = self.now_ms();
        let action = match machine.phase() {
            Phase::Idle if machine.is_key_down() => Action::None,
            Phase::Idle => {
                let mode = machine.mode();
                machine.set_mode(Mode::Toggle);
                let action = machine.on(HotkeyEvent::Pressed, now);
                machine.on(HotkeyEvent::Released, now);
                machine.set_mode(mode);
                action
            }
            Phase::Recording { .. } => machine.on(HotkeyEvent::MaxDurationReached, now),
            Phase::Processing => Action::None,
        };
        // No modifiers are held after a tray click, so Esc works in either mode.
        self.dispatch(&machine, action, true);
    }

    /// Asks the worker to drop the Esc shortcut if nothing is recording.
    /// Call on `Cancelled` / `Failed` pipeline events.
    pub fn sync_escape(&self) {
        // A send error means the runtime is shutting down; nothing to clean up.
        let _ = self.jobs.send(Job::SyncEscape);
    }

    /// Fires [`HotkeyEvent::MaxDurationReached`] if the recording that
    /// started at `since_ms` is still running.
    fn max_duration_reached(&self, state: &AppState, since_ms: u64) {
        let mut machine = lock(&state.machine);
        if machine.phase() != (Phase::Recording { since_ms }) {
            return;
        }
        tracing::info!("maximum recording length reached; stopping");
        let action = machine.on(HotkeyEvent::MaxDurationReached, self.now_ms());
        self.dispatch(&machine, action, false);
    }

    /// Queues `action`. Called with the machine lock held, so the queue order
    /// matches the transition order.
    fn dispatch(&self, machine: &HotkeyMachine, action: Action, escape_allowed: bool) {
        if action == Action::None {
            return;
        }
        let (escape, since_ms) = match machine.phase() {
            Phase::Recording { since_ms } => (escape_allowed, since_ms),
            Phase::Idle | Phase::Processing => (false, 0),
        };
        let job = Job::Run {
            action,
            escape,
            since_ms,
        };
        if self.jobs.send(job).is_err() {
            tracing::error!(?action, "the hotkey worker has stopped; action dropped");
        }
    }
}

/// Global handler for `tauri_plugin_global_shortcut::Builder::with_handler`.
/// Runs on the main thread.
pub fn handle_shortcut(app: &AppHandle, shortcut: &Shortcut, event: ShortcutEvent) {
    let (Some(controller), Some(state)) = (
        app.try_state::<HotkeyController>(),
        app.try_state::<AppState>(),
    ) else {
        return;
    };
    if *shortcut == controller.escape && !is_dictation_hotkey(&state, shortcut) {
        if controller.escape_active.load(Ordering::Acquire) && event.state == ShortcutState::Pressed
        {
            controller.feed(&state, HotkeyEvent::Cancel);
        }
        return;
    }
    let event = match event.state {
        ShortcutState::Pressed => HotkeyEvent::Pressed,
        ShortcutState::Released => HotkeyEvent::Released,
    };
    controller.feed(&state, event);
}

/// Registers the saved hotkey at startup. On failure (usually another app
/// owns the combo) the error becomes the Settings warning, which the next
/// successful save clears, and is returned so the caller can open Settings.
pub fn register_saved(app: &AppHandle, state: &AppState) -> Result<(), String> {
    let accelerator = state.settings().hotkey;
    let result = state.lock_hotkey().replace(app, &accelerator);
    if let Err(err) = &result {
        tracing::warn!("the saved hotkey couldn't be registered at startup");
        let mut warning = lock(&state.load_warning);
        *warning = Some(match warning.take() {
            Some(previous) => format!("{previous} {err}"),
            None => err.clone(),
        });
    }
    result
}

/// `true` when `shortcut` is the configured dictation hotkey (a plain
/// `Escape` hotkey then wins over the cancel shortcut).
fn is_dictation_hotkey(state: &AppState, shortcut: &Shortcut) -> bool {
    state::hotkey::parse(&state.settings().hotkey).is_ok_and(|hotkey| hotkey == *shortcut)
}

/// Executes queued jobs one at a time. Owns the Esc registration, the
/// max-duration timer and the "did this recording actually start" flag.
struct Worker {
    app: AppHandle,
    escape: EscapeKey,
    timer: Option<JoinHandle<()>>,
    /// `since_ms` of the recording whose capture is running. `None` after a
    /// failed start, so its Stop/Cancel don't touch the recorder (and don't
    /// replace the start error with a second one).
    started: Option<u64>,
}

impl Worker {
    async fn run(mut self, mut queue: mpsc::UnboundedReceiver<Job>) {
        while let Some(job) = queue.recv().await {
            let app = self.app.clone();
            let Some(state) = app.try_state::<AppState>() else {
                continue;
            };
            match job {
                Job::Run {
                    action,
                    escape,
                    since_ms,
                } => self.execute(&state, action, escape, since_ms).await,
                Job::SyncEscape => {
                    let recording = matches!(lock(&state.machine).phase(), Phase::Recording { .. });
                    if !recording {
                        self.stop_timer();
                        self.escape.set(&app, false).await;
                    }
                }
            }
        }
    }

    async fn execute(&mut self, state: &AppState, action: Action, escape: bool, since_ms: u64) {
        self.stop_timer();
        let escape = escape && !is_dictation_hotkey(state, &self.escape.shortcut);
        self.escape.set(&self.app, escape).await;

        match action {
            Action::None => {}
            Action::StartRecording => {
                let pipeline = Arc::clone(&state.pipeline);
                let started = async_runtime::spawn_blocking(move || pipeline.start()).await;
                match started {
                    Ok(Ok(())) => {
                        self.started = Some(since_ms);
                        let seconds = state.settings().max_recording_seconds;
                        self.timer = Some(spawn_timer(self.app.clone(), since_ms, seconds));
                    }
                    failed => {
                        // The pipeline already emitted `Failed` (shown by the
                        // overlay). Return the machine to Idle without a
                        // `Cancelled` event, which would hide that error.
                        if let Err(err) = failed {
                            tracing::error!(error = %err, "the recorder start task failed");
                        }
                        self.started = None;
                        {
                            let mut machine = lock(&state.machine);
                            if machine.phase() == (Phase::Recording { since_ms }) {
                                machine.on(HotkeyEvent::Cancel, 0);
                            }
                        }
                        self.escape.set(&self.app, false).await;
                    }
                }
            }
            Action::CancelRecording => {
                if self.started.take().is_some() {
                    let pipeline = Arc::clone(&state.pipeline);
                    if let Err(err) = async_runtime::spawn_blocking(move || pipeline.cancel()).await
                    {
                        tracing::error!(error = %err, "the recorder cancel task failed");
                    }
                }
            }
            Action::StopAndProcess => {
                let done = if self.started.take().is_some() {
                    state.pipeline.stop_and_process().await.is_ok()
                } else {
                    false
                };
                let event = if done {
                    HotkeyEvent::PipelineDone
                } else {
                    HotkeyEvent::PipelineFailed
                };
                if let Some(controller) = self.app.try_state::<HotkeyController>() {
                    controller.feed(state, event);
                }
            }
        }
    }

    fn stop_timer(&mut self) {
        if let Some(timer) = self.timer.take() {
            timer.abort();
        }
    }
}

/// Fires the max-duration stop for the recording that started at `since_ms`.
fn spawn_timer(app: AppHandle, since_ms: u64, seconds: u32) -> JoinHandle<()> {
    async_runtime::spawn(async move {
        tokio::time::sleep(Duration::from_secs(u64::from(seconds))).await;
        if let (Some(controller), Some(state)) = (
            app.try_state::<HotkeyController>(),
            app.try_state::<AppState>(),
        ) {
            controller.max_duration_reached(&state, since_ms);
        }
    })
}

/// The Esc cancel shortcut. Only the worker changes it.
struct EscapeKey {
    shortcut: Shortcut,
    /// Shared with the handler, which ignores Esc while this is `false`.
    active: Arc<AtomicBool>,
    registered: bool,
}

impl EscapeKey {
    async fn set(&mut self, app: &AppHandle, want: bool) {
        if want == self.registered {
            return;
        }
        if !want {
            self.active.store(false, Ordering::Release);
        }
        let shortcut = self.shortcut;
        let handle = app.clone();
        // The plugin blocks until the main thread runs the call.
        let result = async_runtime::spawn_blocking(move || {
            let shortcuts = handle.global_shortcut();
            if want {
                shortcuts.register(shortcut)
            } else {
                shortcuts.unregister(shortcut)
            }
        })
        .await;
        match result {
            Ok(Ok(())) => {
                self.registered = want;
                self.active.store(want, Ordering::Release);
            }
            Ok(Err(err)) => {
                tracing::warn!(error = %err, register = want, "couldn't change the Esc cancel shortcut");
            }
            Err(err) => {
                tracing::error!(error = %err, "the Esc shortcut task failed");
            }
        }
    }
}

fn lock<T: ?Sized>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
