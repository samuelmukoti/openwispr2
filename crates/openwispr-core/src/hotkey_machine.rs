//! Pure, deterministic push-to-talk state machine.
//!
//! Platform adapters translate raw hotkey / timer / pipeline signals into
//! [`HotkeyEvent`]s and execute the returned [`Action`]. Time is injected as
//! `now_ms`, so the machine never sleeps or reads a clock and is fully
//! testable.
//!
//! Rules (see spec "Patterns > Hotkey state machine"):
//! - `key_down` tracks the physical hotkey. `Pressed` sets it and `Released`
//!   clears it in every phase. A `Pressed` while `key_down` is already true is
//!   key-repeat and always yields [`Action::None`].
//! - Hold: fresh `Pressed` in Idle starts; `Released` in Recording stops, or
//!   cancels when held for less than [`MIN_HOLD_MS`] (accidental tap).
//! - Toggle: fresh `Pressed` in Idle starts, fresh `Pressed` in Recording
//!   stops, `Released` does nothing.
//! - `Pressed` while Processing is ignored (the UI shows "busy").
//! - `Cancel` in Recording cancels; `MaxDurationReached` in Recording stops
//!   and processes, in both modes.
//! - `PipelineDone` / `PipelineFailed` in Processing return to Idle.

use serde::{Deserialize, Serialize};

/// Holds shorter than this (in hold mode) are treated as accidental taps and
/// cancelled without calling STT.
pub const MIN_HOLD_MS: u64 = 250;

/// Activation mode for the dictation hotkey.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    /// Record while the hotkey is held; release to stop.
    #[default]
    Hold,
    /// Press once to start, press again to stop.
    Toggle,
}

/// Input to the state machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HotkeyEvent {
    /// The hotkey went down (may be an OS key-repeat).
    Pressed,
    /// The hotkey went up.
    Released,
    /// The user asked to abort the current recording (e.g. Esc).
    Cancel,
    /// The recording hit `maxRecordingSeconds`.
    MaxDurationReached,
    /// The pipeline finished processing the last recording.
    PipelineDone,
    /// The pipeline failed while processing the last recording.
    PipelineFailed,
}

/// What the adapter should do in response to an event.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Action {
    None,
    StartRecording,
    StopAndProcess,
    CancelRecording,
}

/// Current phase of the dictation cycle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Phase {
    Idle,
    Recording { since_ms: u64 },
    Processing,
}

/// Push-to-talk state machine. See the module docs for the rules.
#[derive(Debug, Clone)]
pub struct HotkeyMachine {
    mode: Mode,
    phase: Phase,
    /// Physical hotkey state, used to filter key-repeat.
    key_down: bool,
}

impl Default for HotkeyMachine {
    fn default() -> Self {
        Self::new(Mode::default())
    }
}

impl HotkeyMachine {
    pub fn new(mode: Mode) -> Self {
        Self {
            mode,
            phase: Phase::Idle,
            key_down: false,
        }
    }

    pub fn mode(&self) -> Mode {
        self.mode
    }

    /// Switches the activation mode. Takes effect for the next event; the
    /// current phase (and any in-flight recording) is left untouched.
    pub fn set_mode(&mut self, mode: Mode) {
        self.mode = mode;
    }

    /// Current phase, e.g. so the UI can show "busy" while Processing.
    pub fn phase(&self) -> Phase {
        self.phase
    }

    /// Whether the machine believes the hotkey is physically held.
    pub fn is_key_down(&self) -> bool {
        self.key_down
    }

    /// Feeds one event and returns the action the adapter must perform.
    pub fn on(&mut self, ev: HotkeyEvent, now_ms: u64) -> Action {
        match ev {
            HotkeyEvent::Pressed => {
                if self.key_down {
                    // Key-repeat: never starts or stops anything.
                    return Action::None;
                }
                self.key_down = true;
                match (self.phase, self.mode) {
                    (Phase::Idle, _) => self.start(now_ms),
                    (Phase::Recording { .. }, Mode::Toggle) => self.stop(),
                    (Phase::Recording { .. }, Mode::Hold) | (Phase::Processing, _) => Action::None,
                }
            }
            HotkeyEvent::Released => {
                self.key_down = false;
                match (self.phase, self.mode) {
                    (Phase::Recording { since_ms }, Mode::Hold) => {
                        if now_ms.saturating_sub(since_ms) < MIN_HOLD_MS {
                            self.cancel()
                        } else {
                            self.stop()
                        }
                    }
                    _ => Action::None,
                }
            }
            HotkeyEvent::Cancel => match self.phase {
                Phase::Recording { .. } => self.cancel(),
                _ => Action::None,
            },
            HotkeyEvent::MaxDurationReached => match self.phase {
                Phase::Recording { .. } => self.stop(),
                _ => Action::None,
            },
            HotkeyEvent::PipelineDone | HotkeyEvent::PipelineFailed => {
                if self.phase == Phase::Processing {
                    self.phase = Phase::Idle;
                }
                Action::None
            }
        }
    }

    fn start(&mut self, now_ms: u64) -> Action {
        self.phase = Phase::Recording { since_ms: now_ms };
        Action::StartRecording
    }

    fn stop(&mut self) -> Action {
        self.phase = Phase::Processing;
        Action::StopAndProcess
    }

    fn cancel(&mut self) -> Action {
        self.phase = Phase::Idle;
        Action::CancelRecording
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use HotkeyEvent::*;

    const ALL_EVENTS: [HotkeyEvent; 6] = [
        Pressed,
        Released,
        Cancel,
        MaxDurationReached,
        PipelineDone,
        PipelineFailed,
    ];
    const ALL_MODES: [Mode; 2] = [Mode::Hold, Mode::Toggle];
    const RECORDING_SINCE: u64 = 1_000;

    fn machine(mode: Mode, phase: Phase, key_down: bool) -> HotkeyMachine {
        HotkeyMachine {
            mode,
            phase,
            key_down,
        }
    }

    /// Reference model of the spec, written independently of `on()`.
    fn expected(
        mode: Mode,
        phase: Phase,
        key_down: bool,
        ev: HotkeyEvent,
        now: u64,
    ) -> (Action, Phase) {
        let recording = matches!(phase, Phase::Recording { .. });
        match ev {
            Pressed if key_down => (Action::None, phase),
            Pressed => match phase {
                Phase::Idle => (Action::StartRecording, Phase::Recording { since_ms: now }),
                Phase::Recording { .. } if mode == Mode::Toggle => {
                    (Action::StopAndProcess, Phase::Processing)
                }
                _ => (Action::None, phase),
            },
            Released => match phase {
                Phase::Recording { since_ms } if mode == Mode::Hold => {
                    if now - since_ms < MIN_HOLD_MS {
                        (Action::CancelRecording, Phase::Idle)
                    } else {
                        (Action::StopAndProcess, Phase::Processing)
                    }
                }
                _ => (Action::None, phase),
            },
            Cancel if recording => (Action::CancelRecording, Phase::Idle),
            MaxDurationReached if recording => (Action::StopAndProcess, Phase::Processing),
            PipelineDone | PipelineFailed if phase == Phase::Processing => {
                (Action::None, Phase::Idle)
            }
            _ => (Action::None, phase),
        }
    }

    #[test]
    fn every_phase_mode_event_combination() {
        let phases = [
            Phase::Idle,
            Phase::Recording {
                since_ms: RECORDING_SINCE,
            },
            Phase::Processing,
        ];
        // One "short" and one "long" hold relative to RECORDING_SINCE.
        let times = [
            RECORDING_SINCE + 10,
            RECORDING_SINCE + MIN_HOLD_MS - 1,
            RECORDING_SINCE + MIN_HOLD_MS,
            RECORDING_SINCE + 5_000,
        ];
        let mut checked = 0;
        for mode in ALL_MODES {
            for phase in phases {
                for key_down in [false, true] {
                    for ev in ALL_EVENTS {
                        for now in times {
                            let mut m = machine(mode, phase, key_down);
                            let action = m.on(ev, now);
                            let (want_action, want_phase) =
                                expected(mode, phase, key_down, ev, now);
                            let ctx = format!("mode={mode:?} phase={phase:?} key_down={key_down} ev={ev:?} now={now}");
                            assert_eq!(action, want_action, "action: {ctx}");
                            assert_eq!(m.phase(), want_phase, "phase: {ctx}");
                            assert_eq!(m.mode(), mode, "mode changed: {ctx}");
                            let want_key_down = match ev {
                                Pressed => true,
                                Released => false,
                                _ => key_down,
                            };
                            assert_eq!(m.is_key_down(), want_key_down, "key_down: {ctx}");
                            checked += 1;
                        }
                    }
                }
            }
        }
        assert_eq!(checked, 2 * 3 * 2 * 6 * 4);
    }

    #[test]
    fn hold_press_and_release() {
        let mut m = HotkeyMachine::new(Mode::Hold);
        assert_eq!(m.on(Pressed, 0), Action::StartRecording);
        assert_eq!(m.phase(), Phase::Recording { since_ms: 0 });
        assert_eq!(m.on(Released, 2_000), Action::StopAndProcess);
        assert_eq!(m.phase(), Phase::Processing);
        assert_eq!(m.on(PipelineDone, 2_500), Action::None);
        assert_eq!(m.phase(), Phase::Idle);
    }

    #[test]
    fn hold_key_repeat_is_ignored() {
        let mut m = HotkeyMachine::new(Mode::Hold);
        assert_eq!(m.on(Pressed, 0), Action::StartRecording);
        for t in (30..1_000).step_by(30) {
            assert_eq!(m.on(Pressed, t), Action::None);
            assert_eq!(m.phase(), Phase::Recording { since_ms: 0 });
        }
        assert_eq!(m.on(Released, 1_000), Action::StopAndProcess);
    }

    #[test]
    fn hold_short_tap_cancels() {
        let mut m = HotkeyMachine::new(Mode::Hold);
        assert_eq!(m.on(Pressed, 100), Action::StartRecording);
        assert_eq!(
            m.on(Released, 100 + MIN_HOLD_MS - 1),
            Action::CancelRecording
        );
        assert_eq!(m.phase(), Phase::Idle);
        // Exactly MIN_HOLD_MS is long enough.
        assert_eq!(m.on(Pressed, 1_000), Action::StartRecording);
        assert_eq!(m.on(Released, 1_000 + MIN_HOLD_MS), Action::StopAndProcess);
    }

    #[test]
    fn toggle_press_twice() {
        let mut m = HotkeyMachine::new(Mode::Toggle);
        assert_eq!(m.on(Pressed, 0), Action::StartRecording);
        assert_eq!(m.on(Pressed, 20), Action::None, "repeat");
        assert_eq!(m.on(Released, 50), Action::None);
        assert_eq!(m.phase(), Phase::Recording { since_ms: 0 });
        assert_eq!(m.on(Pressed, 3_000), Action::StopAndProcess);
        assert_eq!(m.on(Pressed, 3_030), Action::None, "repeat");
        assert_eq!(m.on(Released, 3_100), Action::None);
        assert_eq!(m.phase(), Phase::Processing);
        assert_eq!(m.on(PipelineFailed, 4_000), Action::None);
        assert_eq!(m.phase(), Phase::Idle);
    }

    #[test]
    fn toggle_short_tap_is_not_cancelled_on_release() {
        let mut m = HotkeyMachine::new(Mode::Toggle);
        assert_eq!(m.on(Pressed, 0), Action::StartRecording);
        assert_eq!(m.on(Released, 10), Action::None);
        assert_eq!(m.phase(), Phase::Recording { since_ms: 0 });
    }

    #[test]
    fn busy_while_processing() {
        for mode in ALL_MODES {
            let mut m = HotkeyMachine::new(mode);
            m.on(Pressed, 0);
            m.on(Released, 500);
            if mode == Mode::Toggle {
                m.on(Pressed, 1_000);
                m.on(Released, 1_100);
            }
            assert_eq!(m.phase(), Phase::Processing, "{mode:?}");
            assert_eq!(m.on(Pressed, 2_000), Action::None, "{mode:?}");
            assert_eq!(m.on(Released, 2_500), Action::None, "{mode:?}");
            assert_eq!(m.phase(), Phase::Processing, "{mode:?}");
            assert_eq!(m.on(PipelineDone, 3_000), Action::None);
            assert_eq!(m.on(Pressed, 3_500), Action::StartRecording, "{mode:?}");
        }
    }

    #[test]
    fn cancel_while_recording() {
        for mode in ALL_MODES {
            let mut m = HotkeyMachine::new(mode);
            assert_eq!(m.on(Cancel, 0), Action::None, "{mode:?} idle");
            m.on(Pressed, 0);
            assert_eq!(m.on(Cancel, 1_000), Action::CancelRecording, "{mode:?}");
            assert_eq!(m.phase(), Phase::Idle);
            // Hold mode: releasing after a cancel must not stop anything.
            assert_eq!(m.on(Released, 1_500), Action::None, "{mode:?}");
            assert_eq!(m.phase(), Phase::Idle);
        }
    }

    #[test]
    fn max_duration_then_pipeline_done_with_key_still_held() {
        for mode in ALL_MODES {
            let mut m = HotkeyMachine::new(mode);
            assert_eq!(m.on(Pressed, 0), Action::StartRecording);
            assert_eq!(
                m.on(MaxDurationReached, 300_000),
                Action::StopAndProcess,
                "{mode:?}"
            );
            assert_eq!(m.phase(), Phase::Processing);
            assert_eq!(
                m.on(Pressed, 300_030),
                Action::None,
                "{mode:?} repeat while processing"
            );
            assert_eq!(m.on(PipelineDone, 301_000), Action::None);
            assert_eq!(m.phase(), Phase::Idle);
            // The key is still physically held: repeats must not start a second recording.
            for t in (301_030..305_000).step_by(30) {
                assert_eq!(m.on(Pressed, t), Action::None, "{mode:?} repeat after done");
                assert_eq!(m.phase(), Phase::Idle);
            }
            assert_eq!(m.on(Released, 305_000), Action::None, "{mode:?}");
            assert_eq!(m.phase(), Phase::Idle);
            // A fresh press works again.
            assert_eq!(m.on(Pressed, 306_000), Action::StartRecording, "{mode:?}");
        }
    }

    #[test]
    fn stale_events_are_ignored() {
        let mut m = HotkeyMachine::new(Mode::Hold);
        for ev in [
            Released,
            Cancel,
            MaxDurationReached,
            PipelineDone,
            PipelineFailed,
        ] {
            assert_eq!(m.on(ev, 0), Action::None, "{ev:?}");
            assert_eq!(m.phase(), Phase::Idle);
        }
        m.on(Pressed, 0);
        for ev in [PipelineDone, PipelineFailed] {
            assert_eq!(m.on(ev, 100), Action::None, "{ev:?}");
            assert_eq!(m.phase(), Phase::Recording { since_ms: 0 });
        }
    }

    #[test]
    fn set_mode_switches_behavior() {
        let mut m = HotkeyMachine::default();
        assert_eq!(m.mode(), Mode::Hold);
        m.set_mode(Mode::Toggle);
        assert_eq!(m.mode(), Mode::Toggle);
        assert_eq!(m.on(Pressed, 0), Action::StartRecording);
        assert_eq!(m.on(Released, 1_000), Action::None);
        m.set_mode(Mode::Hold);
        assert_eq!(m.phase(), Phase::Recording { since_ms: 0 });
        assert_eq!(m.on(Pressed, 2_000), Action::None);
        assert_eq!(m.on(Released, 2_500), Action::StopAndProcess);
    }

    #[test]
    fn mode_serializes_lowercase() {
        assert_eq!(serde_json::to_string(&Mode::Hold).unwrap(), "\"hold\"");
        assert_eq!(serde_json::to_string(&Mode::Toggle).unwrap(), "\"toggle\"");
        assert_eq!(
            serde_json::from_str::<Mode>("\"toggle\"").unwrap(),
            Mode::Toggle
        );
    }
}
