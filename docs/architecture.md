# OpenWispr architecture

OpenWispr is one dictation pipeline with three front ends. The pipeline logic is platform-neutral and lives in
`crates/openwispr-core` (Rust). It is ported to Kotlin (`apps/android/core`) and TypeScript (`packages/core-ts`).
Each platform supplies thin adapters for audio, speech-to-text, insertion and storage.

## Pipeline

```
           activation                                    pure, platform-neutral (core / :core / core-ts)
 ┌────────────────────────┐            ┌──────────────────────────────────────────────────────────────────┐
 │ desktop: global hotkey │            │                                                                  │
 │   -> HotkeyMachine     │            │  stop -> trim_silence -> no-speech gate (< 300 ms speech: stop)  │
 │ android: mic key       │──start──►  │       │                                                          │
 │   -> ImeController     │            │       ▼                                                          │
 │ web: button/Ctrl+Space │            │  Transcriber ── cloud error + local model installed ──► local    │
 └────────────────────────┘            │       │                                                          │
            │                          │       ▼                                                          │
            ▼                          │  postprocess: artifacts -> whitespace -> fillers -> capitalize   │
 ┌────────────────────────┐            │               -> dictionary replacements                         │
 │ Recorder (adapter)     │  AudioClip │       │                                                          │
 │ capture -> 16 kHz mono │──────────► │       ▼  mode raw | rules | llm                                  │
 │ f32, in memory only    │            │  Cleaner (llm only) with timeout + cleanup_guard::accept         │
 └────────────────────────┘            │       │   failure/timeout/rejection -> rules text                │
                                       │       ▼   accepted -> dictionary re-applied                      │
                                       │  Inserter ─► InsertOutcome { Pasted | Typed | CopiedOnly }       │
                                       │       │                                                          │
                                       │       ▼                                                          │
                                       │  HistorySink (if history.enabled)                                │
                                       └──────────────────────────────────────────────────────────────────┘
                                                       │ PipelineEvent
                                                       ▼
                         RecordingStarted, Level, Transcribing, Cleaning, Inserted, NoSpeech,
                         Failed, Cancelled, Notice  ──► overlay pill / IME status / web UI
```

Rules that hold on every platform:

- Audio is 16 kHz mono `f32` from the moment it leaves the recorder. Cloud upload encodes it as 16-bit PCM WAV in
  memory (`wav.rs`).
- Cleanup never blocks insertion. Every failure path still inserts the rules text and emits a `Notice`.
- The dictionary is applied once in post-processing and again to accepted LLM output. Replacement output is never
  re-matched.
- Post-processing semantics are fixed by `shared/test-vectors/postprocess.json`. Rust, Kotlin and TS all run it.
- The UI is driven only by `PipelineEvent`s (desktop: the `pipeline://state` Tauri event).

## Trait boundaries (ports)

Defined in `crates/openwispr-core/src/traits.rs` and `insert.rs`. The Kotlin and TS ports use the same names.

| Port | Contract | Notes |
|---|---|---|
| `Recorder` | `start()`, `stop() -> AudioClip`, `cancel()` | `stop()` returns 16 kHz mono f32; resampling uses `audio_dsp` |
| `Transcriber` | `async transcribe(&AudioClip, &TranscribeOptions) -> String` | `language: None` = auto; `prompt` = vocabulary (≤ 600 code points) |
| `Cleaner` | `async clean(&str, &CleanupContext) -> String` | Output is untrusted until `cleanup_guard::accept` passes |
| `Inserter` | `insert(&str) -> InsertOutcome` | Blocking; the pipeline calls it via `spawn_blocking` |
| `ClipboardPort` | `read_text`, `read_image`, `write_text`, `write_image`, `clear` | Used by `PasteInserter`; `clear()` is never called on restore |
| `KeyboardPort` | `send_paste`, `type_text`, `modifiers_down`, `release_all_modifiers` | `Blocked` (UIPI) maps to `CopiedOnly` |
| `HistorySink` | `append(&HistoryEntry)` | JSON-lines store capped at `maxEntries` |

`openwispr-core` has no dependency on Tauri, cpal, enigo, whisper-rs or the `windows` crate, so the pipeline,
the hotkey state machine and the paste-and-restore sequencing are all tested on Linux with fakes
(`tests/pipeline.rs`, `insert.rs` unit tests). Provider clients take `{api_key, base_url, client, model}`, so
tests point them at wiremock / MockWebServer / a fake `fetch`.

Other pure pieces: `HotkeyMachine` (hold/toggle, key-repeat latch, 250 ms accidental-tap cancel, max duration),
`settings.rs` (one schema for all platforms, atomic save, backup on corruption), `models.rs` (manifest, streamed
download, SHA-256 verify, atomic rename) and `providers/` (`ProviderFactory` picks engines from settings).

## Platform adapter matrix

| Port / concern | Desktop (Windows, `apps/desktop/src-tauri`) | Android (`apps/android`) | Web (`apps/web` + `apps/server`) |
|---|---|---|---|
| Activation | `tauri-plugin-global-shortcut` → `hotkey.rs` → `HotkeyMachine`; Esc cancel in toggle mode; tray toggle | Mic key in the IME view → `ImeController` (tap < 400 ms latches, hold ≥ 400 ms) | Hold the record button or `Ctrl+Space` (page focus only) |
| `Recorder` | `audio.rs`: cpal (WASAPI), F32/I16/U16, downmix + resample to 16 kHz | `AudioRecorder.kt`: `AudioRecord`, `VOICE_RECOGNITION`, 16 kHz mono PCM16 | `recorder.ts`: `MediaRecorder` (webm/opus → mp4 → ogg); no local resampling, the container is uploaded |
| Local `Transcriber` | `stt_local.rs`: whisper-rs, model kept warm | `:whisper` `WhisperContext.kt`: whisper.cpp via JNI, per-ABI optimized `.so` | — (cloud only) |
| Cloud `Transcriber` | core `OpenAiTranscriber` (BYO key) | `:core` `OpenAiTranscriber` (OkHttp) | `POST /api/transcribe` → server → core-ts `OpenAiTranscriber` |
| `Cleaner` | core `AnthropicCleaner` / `OpenAiCleaner` | `:core` `AnthropicCleaner` / `OpenAiCleaner` | `POST /api/cleanup` → server → core-ts cleaners; the guard runs in the browser (`dictation.ts`) |
| `Inserter` | core `PasteInserter` + `TauriClipboard` (clipboard-manager) + `EnigoKeyboard` (Ctrl + VK_V, `GetAsyncKeyState`); or type mode | `InputConnection.commitText` in `DictationImeService`; clipboard + toast if the field went away | `insertAtCaret` into the in-page `<textarea>`; Copy button |
| `HistorySink` | core `HistoryStore`, `app_data_dir()/history.jsonl` | `HistoryStore.kt`, `filesDir/history.jsonl` (no writes for incognito fields) | `localStorage` |
| Settings | core `Settings`, `app_config_dir()/settings.json` | `SettingsRepository.kt` (DataStore, same JSON schema) | `localStorage` |
| Secrets | `secrets.rs`: keyring 4 → Windows Credential Manager (service `dev.openwispr.desktop`) | `SecretStore.kt`: Android Keystore AES-256-GCM | Server env only (`OPENAI_API_KEY`, `ANTHROPIC_API_KEY`); browser holds the access token in `sessionStorage` |
| Models | core `models.rs` → `app_data_dir()/models` | `ModelManager.kt` → `filesDir/models` | — |
| UI | React settings window + non-focusable overlay pill (`overlay.rs`), tray (`tray.rs`) | Classic-View IME input view; Compose `MainActivity` for onboarding/settings | React SPA |

## Threading model

### Desktop

- **Main thread (Tauri/tao event loop):** the global-shortcut handler runs here. It only advances `HotkeyMachine`
  and queues the resulting `Action` while holding the machine lock, so queue order equals transition order. Tray
  menu events and overlay show/hide (`SetWindowPos` with `SWP_NOACTIVATE` on Windows) also run here.
- **Hotkey worker task** (`tauri::async_runtime::spawn`, fed by an unbounded mpsc): runs Start, Cancel and Stop
  strictly in order. Blocking recorder calls go through `spawn_blocking`. It registers and unregisters the Esc
  shortcut outside the plugin callback to avoid re-entrancy, and owns the per-recording max-duration timer.
- **cpal capture thread:** `cpal::Stream` is `!Send`, so a dedicated thread owns it. The data callback sends samples
  over `std::sync::mpsc`, and RMS level reports go out at about 20 Hz. Stream errors are reported on a separate
  thread, so the error handler can lock and cancel the recorder without deadlocking against `stop()`'s join.
- **Whisper:** one `WhisperContext` loaded once (warmed at startup in a background task, `tokio::sync::OnceCell`),
  and one `WhisperState` behind a `Mutex`. `state.full()` runs in `tokio::task::spawn_blocking` with fresh
  `FullParams` per call.
- **Insertion:** `PasteInserter` sleeps (modifier wait, restore delay), so the pipeline runs it in `spawn_blocking`.
- **Cloud calls:** async `reqwest` on the Tokio runtime. The LLM call is wrapped in `tokio::time::timeout`.

### Android

- **IME main thread:** `DictationImeService` and `ImeController` run on a main-thread scope. Only the service
  touches `InputConnection`, `EditorInfo` and `ClipboardManager`; the controller sees plain Kotlin interfaces
  (`TextTarget`, `ClipboardSink`, `Recorder`, `Toaster`, `HistoryWriter`), so it is JVM-tested without Robolectric.
- **Recording:** the `AudioRecord` read loop runs on `Dispatchers.IO` (100 ms blocking reads). `stop()`/`cancel()`
  call `AudioRecord.stop()` under a lock to unblock it.
- **Transcription and pipeline:** whisper.cpp `transcribe` and the `:core` `Pipeline` run on `Dispatchers.Default`.
  Cleanup is bounded by `withTimeoutOrNull`. OkHttp calls are bridged with `suspendCancellableCoroutine`
  (cancellation cancels the call).
- **Storage:** DataStore, Keystore reads, history appends and model downloads run on `Dispatchers.IO`. The model is
  loaded lazily on the first input-view show and released in `onDestroy`.

### Web and server

- **Browser:** everything runs on the main thread. `MediaRecorder` produces chunks, and `fetch` calls use
  `AbortSignal.timeout`.
- **Server:** a single Node event loop (Hono on `@hono/node-server`). Upstream calls use the injected `fetch` with
  timeouts. The rate limit is an in-memory fixed window per client.

## Privacy model

- **Audio:** in memory only, on every platform. It is never written to disk or logged, and it is dropped after
  transcription. With the local engine (the default on desktop and Android) it never leaves the device. It goes to
  OpenAI only when the user picks the cloud engine (desktop/Android) or uses the web app.
- **Text:** transcripts leave the device only for cloud STT responses and opt-in LLM cleanup. The cleanup prompt
  tells the model to treat the transcript as text, not instructions, and `cleanup_guard` rejects answers, tag echoes
  and empty or truncated output.
- **Keys:** bring-your-own. They are stored in Windows Credential Manager or an Android Keystore AES-GCM key, and
  on the web only in the server's environment. They are read at call time and never written to settings JSON,
  history, bundles or fixtures. `Debug`/`toString` implementations redact them, and the UIs show only "set" or
  "not set".
- **Proxy:** the web proxy is not an open relay. It requires a bearer access token (constant-time compare), has a
  CORS allowlist, body size limits and a per-client rate limit, and maps upstream errors to generic 502s without
  echoing upstream bodies.
- **History:** local only (app data dir, app-private storage, `localStorage`), capped, deletable and optional. Android
  incognito fields (`IME_FLAG_NO_PERSONALIZED_LEARNING`) never write history. Password fields refuse dictation.
- **Logs:** lengths, durations, engines and outcomes only. No transcript text or keys at info level or above (tested
  in `tests/pipeline.rs`).
- **Telemetry:** none. There are no accounts, no analytics and no update pings.
- **Clipboard:** paste insertion briefly puts the transcript on the clipboard and restores the previous text or
  image afterwards. Windows clipboard history (Win+V) can still record it; the "type" insertion method avoids the
  clipboard.
