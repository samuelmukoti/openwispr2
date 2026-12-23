# Manual verification: Windows and Android device checks

The spec's QA Acceptance Criteria include end-to-end rows marked **[Windows]** and **[Android device]**. They can't
run on the Linux agent box. This file records the result of each row and the exact steps to run it.

Recorded 2026-12-23 at commit `80008b9` (branch `devstation/task-dba37510`).

## Status

| # | Row | Result |
|---|-----|--------|
| W1 | Hold-to-talk into Notepad | PENDING MANUAL VERIFICATION |
| W2 | Toggle mode + Esc cancel | PENDING MANUAL VERIFICATION |
| W3 | Elevated target | PENDING MANUAL VERIFICATION |
| W4 | Hotkey conflict | PENDING MANUAL VERIFICATION |
| W5 | Russian layout + image clipboard | PENDING MANUAL VERIFICATION |
| W6 | Pill never steals focus | PENDING MANUAL VERIFICATION |
| W7 | Tray lifecycle + second launch | PENDING MANUAL VERIFICATION |
| W8 | LLM cleanup fallback | PENDING MANUAL VERIFICATION |
| A1 | Onboarding + dictation | PENDING MANUAL VERIFICATION |
| A2 | Password field | PENDING MANUAL VERIFICATION |
| A3 | Switch keyboard | PENDING MANUAL VERIFICATION |
| A0 | Android 14+ IME mic spike (subtask 8-4) | PENDING MANUAL VERIFICATION (steps in `.devstation/specs/task-dba37510/build-progress.txt`, subtask-8-4) |

**Why every row is pending:** the agent box is Linux (5.15) with no Windows host, no Wine and no VM. The desktop
crate can't even link here (no GTK/WebKit), so the app has never been run. There is no Android device and no
emulator: the SDK at `/opt/android-sdk` has no `emulator` package and no system images, `/dev/kvm` doesn't exist,
and the command hook blocks `adb`. A debug APK is built (`apps/android/app/build/outputs/apk/debug/app-debug.apk`)
but has never been installed.

**CI:** the CI jobs have **not run**. `origin` (`github.com/samuelmukoti/openwispr2`) holds only the initial commit on
`main`, this branch has not been pushed, and `gh api repos/samuelmukoti/openwispr2/actions/runs` reports
`total_count: 0`. So neither `desktop-windows` (`cargo test -p openwispr-desktop` + NSIS build) nor `android`
(`:core:test :app:testDebugUnitTest :app:assembleDebug`) has a result. The `android` job's Gradle tasks pass
locally (179 `:core` and 62 `:app` tests, see subtask-10-3), but that isn't a CI run. Also, CI doesn't automate any
of the rows below: they need a person at a real desktop or device.

**Automated coverage of the logic behind each row:** listed per row as "Covered by". These tests pass on Linux and
prove the platform-free logic. They don't prove the Windows/Android adapters, which is what the rows check.

When a row is run, replace PENDING with `PASS` or `FAIL`, the date, the machine (Windows build / device model and
`ro.build.version.sdk`) and what you saw. Copy any FAIL into `AGENTS.md` → Open questions.

## Windows

### Setup (once for W1 to W8)

1. Get the installer: either push the branch and download the `openwispr-windows-nsis` artifact from the
   `desktop-windows` job, or build on Windows from the repo root with `npm ci`,
   `npm run build -w @openwispr/desktop`, then `npm run tauri -w @openwispr/desktop -- build`. The installer is
   `target/release/bundle/nsis/OpenWispr_*_x64-setup.exe`.
2. Install it and start OpenWispr from the Start menu. A tray icon appears and Settings opens on first run.
3. General tab: hotkey `Ctrl+Shift+Space`, mode "Hold to talk (release to transcribe)". Transcription tab: engine
   Local, download `base.en` and wait for "installed". Cleanup tab: Rules.
4. Put known text on the clipboard first (e.g. copy the word `CLIPBOARD-BEFORE` from anywhere).

### W1. Hold-to-talk into Notepad — PENDING MANUAL VERIFICATION

1. Open Notepad and click into the document.
2. Hold `Ctrl+Shift+Space`, say "Hello world, this is a test.", release.
3. Expected: the pill appears at the bottom center showing recording (level meter), then transcribing.
   `Hello world, this is a test. ` (with the trailing space) is inserted at the caret. Then press `Ctrl+V` in a new
   line: it must paste `CLIPBOARD-BEFORE` (the previous clipboard was restored).
4. A tap under 250 ms must insert nothing (short-tap cancel).

Covered by: `hotkey_machine.rs` hold/short-tap tests, `insert.rs` `paste_sequence_order_and_text_restore`,
`tests/pipeline.rs` `happy_path_events_text_and_history`.

### W2. Toggle mode + Esc cancel — PENDING MANUAL VERIFICATION

1. General tab: select "Toggle (press to start, press again to stop; Esc cancels)".
2. Focus Notepad. Press and release `Ctrl+Shift+Space`, speak a sentence, press `Esc`.
3. Expected: nothing is inserted, the pill hides at once and the tray's toggle item reads "Start dictation" again
   (Idle). Press the hotkey once more: a new recording starts normally.
4. Also check that a normal toggle (press, speak, press) inserts text, and that `Esc` typed while idle still reaches
   Notepad/other apps (Esc is only grabbed while recording).
5. Set the mode back to Hold.

Covered by: `hotkey_machine.rs` `toggle_press_twice`, `cancel_while_recording`,
`toggle_short_tap_is_not_cancelled_on_release`.

### W3. Elevated target — PENDING MANUAL VERIFICATION

1. Start Notepad with "Run as administrator" (OpenWispr itself runs unelevated).
2. Click into it and dictate.
3. Expected: nothing is typed (UIPI blocks injected input). The pill shows the toast "Copied — press Ctrl+V".
   Pressing `Ctrl+V` pastes the transcript. History shows the entry as "Copied only (...)".

Covered by: `insert.rs` (`Blocked` → `CopiedOnly`), `tests/pipeline.rs` `copied_only_is_surfaced_and_recorded`,
`overlay.test.tsx` "shows the copied toast for a CopiedOnly insert". The `#[cfg(all(test, windows))]` tests in
`apps/desktop/src-tauri/src/insert.rs` (`InputError::Simulate` → `Blocked`) run only in `desktop-windows`.

### W4. Hotkey conflict — PENDING MANUAL VERIFICATION

1. Have another app own a global combo, e.g. AutoHotkey v2 with a script containing `^!k::MsgBox "taken"`
   (`Ctrl+Alt+K`), or any app with a global shortcut (PowerToys, ShareX).
2. Settings → General → hotkey field: press `Ctrl+Alt+K`, click Save.
3. Expected: an error alert says the combo couldn't be registered and that `Ctrl+Shift+Space` is still active. The
   saved hotkey stays `Ctrl+Shift+Space`.
4. Click outside the hotkey field (this re-registers the saved combo), focus Notepad and dictate with
   `Ctrl+Shift+Space`: it still works. `Ctrl+Alt+K` still opens the other app's message box.

Covered by: `App.test.tsx` "shows a conflict, keeps the old hotkey and resumes on blur" (mocked backend);
`HotkeyRegistration::replace` registers the new combo before releasing the old one.

### W5. Russian layout + image clipboard — PENDING MANUAL VERIFICATION

1. Windows Settings → Time & language → Language & region: add Russian. Switch the input language to Russian
   (`Win+Space`) and keep it active for Notepad.
2. `Win+Shift+S` and snip a region (the image is now on the clipboard).
3. Focus Notepad and dictate an English sentence.
4. Expected: the transcript is pasted (the paste uses the VK_V virtual key, so the Cyrillic layout doesn't turn it
   into `Ctrl+М`). Then open Paint and press `Ctrl+V`: the snipped image is pasted (the image was restored).

Covered by: `insert.rs` `image_clipboard_is_restored_as_image` and `unknown_or_empty_clipboard_is_never_cleared`.
VK_V and the always-released Ctrl are checked by the Windows-only tests in `apps/desktop/src-tauri/src/insert.rs`.

### W6. Pill never steals focus — PENDING MANUAL VERIFICATION

1. Type a few words in Notepad and leave the caret at the end.
2. Start dictation (hold), and while the pill is visible click on it. Keep speaking, then release.
3. Expected: Notepad's title bar stays active and the caret keeps blinking the whole time. The click passes through
   the pill to whatever is under it (the pill ignores cursor events). The text lands in Notepad. The pill never shows
   in the taskbar or in `Alt+Tab`.
4. Repeat in toggle mode and with a second monitor if one is available (the pill uses the primary monitor's work area).

Covered by: nothing automated on Windows. `overlay.rs` shows the pill with `SetWindowPos(..., SWP_NOACTIVATE |
SWP_SHOWWINDOW)` and `WS_EX_NOACTIVATE`. That module was only cross-checked with clippy for
`x86_64-pc-windows-msvc` (subtask-5-5 in build-progress.txt).

### W7. Tray lifecycle + second launch — PENDING MANUAL VERIFICATION

1. Tray icon → Open Settings, then close the Settings window with the X.
2. Expected: the process keeps running and the tray icon stays. Dictate into Notepad: it still works.
3. Launch OpenWispr again from the Start menu.
4. Expected: the existing Settings window is shown and focused. There is still exactly one tray icon (check the
   overflow area too) and one `OpenWispr` process in Task Manager.
5. Tray → Quit: the process exits and the tray icon goes away.

Covered by: nothing automated (`lib.rs` single-instance plugin, `CloseRequested` → hide, `ExitRequested{code: None}`
→ prevent exit).

### W8. LLM cleanup fallback — PENDING MANUAL VERIFICATION

1. API Keys tab: save an invalid Anthropic key (e.g. `sk-ant-invalid`). Cleanup tab: mode LLM, provider Anthropic.
2. Focus Notepad and dictate "um so uh hello".
3. Expected: `So hello` inserted (Whisper may add punctuation, e.g. `So hello.`; rules mode turns
   "Um, so, uh, hello." into `So hello.`), within about the 4000 ms cleanup timeout. The pill shows a notice that
   cleanup failed and the rules text was used. No "Failed" state.
4. Remove the invalid key afterwards.

Covered by: `tests/pipeline.rs` `cleanup_timeout_inserts_rules_text_within_budget` and
`guard_rejections_fall_back_to_rules_text`. Checked on Linux with core-ts `postprocess` (rules, fillers removed):
`"um so uh hello"` → `"So hello"`, `"Um, so, uh, hello."` → `"So hello."`.

## Android device

### Setup

1. Device or emulator on API 26+. Use API 34+ for A0. On an emulator turn on Extended controls → Microphone →
   "Virtual microphone uses host audio input", or the mic records zeros.
2. Build `npm run gradle -- :app:assembleDebug` (or take the `android` CI job's output) and install
   `adb install -r apps/android/app/build/outputs/apk/debug/app-debug.apk`. Don't pass `-g` for A1, so the mic
   permission prompt is part of onboarding.
3. Run A0 (the API 34+ IME mic spike) first. If it fails, stop and record it; adding a foreground service is a
   product decision.

### A1. Onboarding + dictation — PENDING MANUAL VERIFICATION

1. Open the OpenWispr app. The Setup checklist shows four steps.
2. "Enable the keyboard": opens the system keyboard settings; turn on OpenWispr. Return: the step is ticked.
3. "Select it": choose OpenWispr in the input method picker. Closing the picker ticks the step without leaving the
   app.
4. "Allow the microphone": grant the permission.
5. "Download a speech model": select `base.en-q5_1`, Download, wait for the progress bar to finish and the model to
   show as installed. The "Try it" field appears.
6. Open Chrome, tap the search box (the OpenWispr keyboard shows), tap the mic, say "Hello world", tap the mic again.
7. Expected: the status goes recording → transcribing and `Hello world` (rules-cleaned, trailing space per settings)
   is committed into the search box. The History tab shows the entry.
8. Also try holding the mic (≥ 400 ms) while speaking and releasing: the same result.

Covered by: `ImeControllerTest` (commit on success, tap vs hold timing, finish-input → clipboard fallback, dead
target), `ModelManagerTest` (checksum, progress), `:core` conformance tests.

### A2. Password field — PENDING MANUAL VERIFICATION

1. Focus a password field with the OpenWispr keyboard (e.g. a website login form in Chrome, or a Wi-Fi password
   dialog).
2. Expected: the mic button is greyed out and disabled, and the status shows "Dictation is off in password fields."
   Tapping it does nothing (no recording, no toast).
3. Move to a normal text field: the mic is enabled again.

Covered by: `ImeControllerTest` "password fields refuse to record" (4 class/variation combos) and "leaving a password
field re-enables the mic".

### A3. Switch keyboard — PENDING MANUAL VERIFICATION

1. Make Gboard (or another keyboard) current, then switch to OpenWispr through the picker.
2. In a text field, tap OpenWispr's switch key.
3. Expected: the previous keyboard (Gboard) comes back. On API < 28, or if the system can't switch back, the input
   method picker opens instead. Long-pressing the switch key always opens the picker.

Covered by: nothing automated (`DictationImeService` calls `switchToPreviousInputMethod()` on API 28+).
